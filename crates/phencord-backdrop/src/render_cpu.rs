//! CPU wallpaper composer (Cover/Contain/Stretch + separable blur + dim) producing 32-bit BGRA
//! buffers for Windows `CreateDIBSection` (compiled and unit-tested cross-platform).

use phencord_common::config::BackdropFit;
use phencord_common::BackdropConfig;

use crate::picture::DecodedImage;

/// Maximum rendered backdrop surface dimension on either axis (prevents excessive RAM usage).
pub(crate) const MAX_RENDER_DIM: u32 = 3840;

/// Computes a bounded render surface size `<= MAX_RENDER_DIM` per axis while preserving aspect ratio.
pub fn clamped_render_size(dst_w: u32, dst_h: u32) -> Option<(u32, u32)> {
    if dst_w == 0 || dst_h == 0 {
        return None;
    }
    if dst_w <= MAX_RENDER_DIM && dst_h <= MAX_RENDER_DIM {
        return Some((dst_w, dst_h));
    }
    let scale = f64::from(MAX_RENDER_DIM) / f64::from(dst_w.max(dst_h));
    let out_w = ((f64::from(dst_w) * scale).round() as u32).clamp(1, MAX_RENDER_DIM);
    let out_h = ((f64::from(dst_h) * scale).round() as u32).clamp(1, MAX_RENDER_DIM);
    Some((out_w, out_h))
}

/// Renders `img` into a top-down 32-bit BGRA buffer, proportionally downscaling viewports larger
/// than `MAX_RENDER_DIM` (e.g. 5120x1440 ultrawide / 5K displays) and returning `(bgra, rw, rh)`.
pub fn render_backdrop_bgra_scaled(
    img: &DecodedImage,
    dst_w: u32,
    dst_h: u32,
    cfg: &BackdropConfig,
) -> Option<(Vec<u8>, u32, u32)> {
    let (rw, rh) = clamped_render_size(dst_w, dst_h)?;
    if rw == dst_w && rh == dst_h {
        return render_backdrop_bgra(img, rw, rh, cfg).map(|bgra| (bgra, rw, rh));
    }
    let mut scaled_cfg = cfg.clone();
    if scaled_cfg.blur.is_finite() && scaled_cfg.blur > 0.0 {
        scaled_cfg.blur *= rw as f32 / dst_w as f32;
    }
    render_backdrop_bgra(img, rw, rh, &scaled_cfg).map(|bgra| (bgra, rw, rh))
}

/// Renders `img` into a top-down 32-bit BGRA buffer of size `dst_w x dst_h` honoring
/// `cfg.fit`, `cfg.blur`, and `cfg.dim`.
pub fn render_backdrop_bgra(
    img: &DecodedImage,
    dst_w: u32,
    dst_h: u32,
    cfg: &BackdropConfig,
) -> Option<Vec<u8>> {
    if img.width == 0
        || img.height == 0
        || dst_w == 0
        || dst_h == 0
        || dst_w > MAX_RENDER_DIM
        || dst_h > MAX_RENDER_DIM
        || !cfg.blur.is_finite()
        || !cfg.dim.is_finite()
    {
        return None;
    }
    let expected_src = (img.width as usize)
        .checked_mul(img.height as usize)?
        .checked_mul(4)?;
    if img.rgba.len() < expected_src {
        return None;
    }

    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let sw = img.width as f32;
    let sh = img.height as f32;
    let vw = dst_w as f32;
    let vh = dst_h as f32;

    let src_aspect = sw / sh;
    let dst_aspect = vw / vh;
    let (scale_x, scale_y) = match cfg.fit {
        BackdropFit::Stretch => (1.0_f32, 1.0_f32),
        BackdropFit::Cover => {
            if dst_aspect > src_aspect {
                (1.0, src_aspect / dst_aspect)
            } else {
                (dst_aspect / src_aspect, 1.0)
            }
        }
        BackdropFit::Contain => {
            if dst_aspect > src_aspect {
                (dst_aspect / src_aspect, 1.0)
            } else {
                (1.0, src_aspect / dst_aspect)
            }
        }
    };

    let dim_factor = (1.0 - cfg.dim.clamp(0.0, 0.95)).clamp(0.05, 1.0);
    let mut bgra = vec![0u8; dw.checked_mul(dh)?.checked_mul(4)?];

    // Letterbox fill color matching macOS Metal backdrop (`rgb(8, 8, 12)`).
    let lb_b = (12.0 * dim_factor).round() as u8;
    let lb_g = (8.0 * dim_factor).round() as u8;
    let lb_r = (8.0 * dim_factor).round() as u8;

    let max_sx = img.width - 1;
    let max_sy = img.height - 1;
    let sw_stride = img.width as usize;

    for y in 0..dh {
        let v = (y as f32 + 0.5) / vh;
        let tv = (v - 0.5) * scale_y + 0.5;
        let row_out = y * dw * 4;
        if !(0.0..=1.0).contains(&tv) {
            for x in 0..dw {
                let o = row_out + x * 4;
                bgra[o] = lb_b;
                bgra[o + 1] = lb_g;
                bgra[o + 2] = lb_r;
                bgra[o + 3] = 255;
            }
            continue;
        }
        let fy = (tv * sh - 0.5).clamp(0.0, max_sy as f32);
        let y0 = fy.floor() as u32;
        let y1 = (y0 + 1).min(max_sy);
        let wy = fy - y0 as f32;
        let iy0 = y0 as usize * sw_stride;
        let iy1 = y1 as usize * sw_stride;

        for x in 0..dw {
            let u = (x as f32 + 0.5) / vw;
            let tu = (u - 0.5) * scale_x + 0.5;
            let o = row_out + x * 4;
            if !(0.0..=1.0).contains(&tu) {
                bgra[o] = lb_b;
                bgra[o + 1] = lb_g;
                bgra[o + 2] = lb_r;
                bgra[o + 3] = 255;
                continue;
            }
            let fx = (tu * sw - 0.5).clamp(0.0, max_sx as f32);
            let x0 = fx.floor() as u32;
            let x1 = (x0 + 1).min(max_sx);
            let wx = fx - x0 as f32;

            let i00 = (iy0 + x0 as usize) * 4;
            let i10 = (iy0 + x1 as usize) * 4;
            let i01 = (iy1 + x0 as usize) * 4;
            let i11 = (iy1 + x1 as usize) * 4;

            let w00 = (1.0 - wx) * (1.0 - wy);
            let w10 = wx * (1.0 - wy);
            let w01 = (1.0 - wx) * wy;
            let w11 = wx * wy;

            let r = f32::from(img.rgba[i00]) * w00
                + f32::from(img.rgba[i10]) * w10
                + f32::from(img.rgba[i01]) * w01
                + f32::from(img.rgba[i11]) * w11;
            let g = f32::from(img.rgba[i00 + 1]) * w00
                + f32::from(img.rgba[i10 + 1]) * w10
                + f32::from(img.rgba[i01 + 1]) * w01
                + f32::from(img.rgba[i11 + 1]) * w11;
            let b = f32::from(img.rgba[i00 + 2]) * w00
                + f32::from(img.rgba[i10 + 2]) * w10
                + f32::from(img.rgba[i01 + 2]) * w01
                + f32::from(img.rgba[i11 + 2]) * w11;

            bgra[o] = (b * dim_factor).round().clamp(0.0, 255.0) as u8;
            bgra[o + 1] = (g * dim_factor).round().clamp(0.0, 255.0) as u8;
            bgra[o + 2] = (r * dim_factor).round().clamp(0.0, 255.0) as u8;
            bgra[o + 3] = 255;
        }
    }

    let radius = cfg.blur.clamp(0.0, 48.0).round() as usize;
    if radius > 0 {
        let mut scratch = vec![0u8; bgra.len()];
        // Two separable box-blur passes approximate a smooth Gaussian blur in O(W * H).
        for _ in 0..2 {
            box_blur_h(&bgra, &mut scratch, dw, dh, radius);
            box_blur_v(&scratch, &mut bgra, dw, dh, radius);
        }
    }

    Some(bgra)
}

fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let win = (radius * 2 + 1) as u32;
    let max_x = w - 1;
    for y in 0..h {
        let row = y * w * 4;
        let (mut sb, mut sg, mut sr) = (0u32, 0u32, 0u32);
        for d in 0..=radius {
            let p = row;
            sb += u32::from(src[p]);
            sg += u32::from(src[p + 1]);
            sr += u32::from(src[p + 2]);
            if d > 0 {
                let rx = d.min(max_x);
                let rp = row + rx * 4;
                sb += u32::from(src[rp]);
                sg += u32::from(src[rp + 1]);
                sr += u32::from(src[rp + 2]);
            }
        }
        for x in 0..w {
            let o = row + x * 4;
            dst[o] = (sb / win) as u8;
            dst[o + 1] = (sg / win) as u8;
            dst[o + 2] = (sr / win) as u8;
            dst[o + 3] = 255;

            let rem_x = x.saturating_sub(radius);
            let add_x = (x + radius + 1).min(max_x);
            let rp = row + rem_x * 4;
            let ap = row + add_x * 4;
            sb = sb + u32::from(src[ap]) - u32::from(src[rp]);
            sg = sg + u32::from(src[ap + 1]) - u32::from(src[rp + 1]);
            sr = sr + u32::from(src[ap + 2]) - u32::from(src[rp + 2]);
        }
    }
}

fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let win = (radius * 2 + 1) as u32;
    let max_y = h - 1;
    let stride = w * 4;
    for x in 0..w {
        let col = x * 4;
        let (mut sb, mut sg, mut sr) = (0u32, 0u32, 0u32);
        for d in 0..=radius {
            sb += u32::from(src[col]);
            sg += u32::from(src[col + 1]);
            sr += u32::from(src[col + 2]);
            if d > 0 {
                let ry = d.min(max_y);
                let rp = ry * stride + col;
                sb += u32::from(src[rp]);
                sg += u32::from(src[rp + 1]);
                sr += u32::from(src[rp + 2]);
            }
        }
        for y in 0..h {
            let o = y * stride + col;
            dst[o] = (sb / win) as u8;
            dst[o + 1] = (sg / win) as u8;
            dst[o + 2] = (sr / win) as u8;
            dst[o + 3] = 255;

            let rem_y = y.saturating_sub(radius);
            let add_y = (y + radius + 1).min(max_y);
            let rp = rem_y * stride + col;
            let ap = add_y * stride + col;
            sb = sb + u32::from(src[ap]) - u32::from(src[rp]);
            sg = sg + u32::from(src[ap + 1]) - u32::from(src[rp + 1]);
            sr = sr + u32::from(src[ap + 2]) - u32::from(src[rp + 2]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_bgra_with_dim_blur_and_fit_modes() {
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let i = (y * 4 + x) * 4;
                rgba[i] = if x < 2 { 200 } else { 40 };
                rgba[i + 1] = 100;
                rgba[i + 2] = 50;
                rgba[i + 3] = 255;
            }
        }
        let img = DecodedImage {
            width: 4,
            height: 4,
            rgba,
        };
        let mut cfg = BackdropConfig {
            enabled: true,
            blur: 0.0,
            dim: 0.5,
            fit: BackdropFit::Stretch,
            ..Default::default()
        };
        let out = render_backdrop_bgra(&img, 8, 8, &cfg).expect("bgra");
        assert_eq!(out.len(), 8 * 8 * 4);
        // Left side R=200*0.5=100, G=100*0.5=50, B=50*0.5=25 in BGRA order.
        assert_eq!((out[0], out[1], out[2], out[3]), (25, 50, 100, 255));

        // Contain into wider viewport produces letterbox bars on the left/right edges.
        cfg.fit = BackdropFit::Contain;
        let wide = render_backdrop_bgra(&img, 16, 4, &cfg).expect("contain");
        assert_eq!((wide[0], wide[1], wide[2]), (6, 4, 4));

        // Blur smoothly blends the sharp center edge without panicking.
        cfg.fit = BackdropFit::Cover;
        cfg.blur = 4.0;
        let blurred = render_backdrop_bgra(&img, 16, 16, &cfg).expect("blur");
        assert_eq!(blurred.len(), 16 * 16 * 4);

        // Non-finite config values are rejected cleanly.
        cfg.blur = f32::NAN;
        assert!(render_backdrop_bgra(&img, 8, 8, &cfg).is_none());
    }

    #[test]
    fn downscales_oversized_ultrawide_and_5k_viewports() {
        assert_eq!(clamped_render_size(0, 1080), None);
        assert_eq!(clamped_render_size(1920, 0), None);
        assert_eq!(clamped_render_size(2560, 1440), Some((2560, 1440)));
        assert_eq!(clamped_render_size(5120, 1440), Some((3840, 1080)));
        assert_eq!(clamped_render_size(5120, 2880), Some((3840, 2160)));
        assert_eq!(clamped_render_size(1440, 5120), Some((1080, 3840)));

        let img = DecodedImage {
            width: 4,
            height: 4,
            rgba: vec![128u8; 4 * 4 * 4],
        };
        let cfg = BackdropConfig {
            enabled: true,
            blur: 4.0,
            dim: 0.25,
            fit: BackdropFit::Cover,
            ..Default::default()
        };
        // Exact unscaled call rejects > MAX_RENDER_DIM, whereas scaled downscales proportionally.
        assert!(render_backdrop_bgra(&img, 5120, 16, &cfg).is_none());
        let (bgra, rw, rh) = render_backdrop_bgra_scaled(&img, 5120, 16, &cfg).expect("scaled");
        assert_eq!((rw, rh), (MAX_RENDER_DIM, 12));
        assert_eq!(bgra.len(), rw as usize * rh as usize * 4);

        let (bgra_tall, tw, th) =
            render_backdrop_bgra_scaled(&img, 16, 5120, &cfg).expect("scaled tall");
        assert_eq!((tw, th), (12, MAX_RENDER_DIM));
        assert_eq!(bgra_tall.len(), tw as usize * th as usize * 4);
    }
}
