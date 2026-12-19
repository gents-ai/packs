//! Pure image pipeline: shm pixels → (downscale) → RGB → undo transform → JPEG.
//!
//! The order is chosen for speed: the full-size buffer is touched exactly once,
//! by the SIMD resizer working directly on the 4-byte shm pixels (no alpha
//! premultiplication; the X byte of `Xrgb8888` is ignored). Channel swizzling,
//! the transform and JPEG encoding then run on the small image only.

use std::time::{Duration, Instant};

use fast_image_resize as fir;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, RgbImage, codecs::jpeg::JpegEncoder, imageops};
use thiserror::Error;

/// Default JPEG quality.
pub const DEFAULT_JPEG_QUALITY: u8 = 80;

/// Shared-memory pixel layouts we accept (all 4 bytes per pixel, little endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// `wl_shm` `xrgb8888`: bytes B, G, R, X.
    Xrgb8888,
    /// `wl_shm` `argb8888` (premultiplied): bytes B, G, R, A.
    Argb8888,
    /// `xbgr8888`: bytes R, G, B, X.
    Xbgr8888,
    /// `abgr8888`: bytes R, G, B, A.
    Abgr8888,
}

impl PixelFormat {
    /// Whether the red byte comes first in memory.
    pub const fn red_first(self) -> bool {
        matches!(self, Self::Xbgr8888 | Self::Abgr8888)
    }
}

/// Transform the compositor applied to the buffer contents (`wl_output.transform`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Transform {
    /// Upright.
    #[default]
    Normal,
    /// Rotated 90° counter-clockwise.
    Rotate90,
    /// Rotated 180°.
    Rotate180,
    /// Rotated 270° counter-clockwise.
    Rotate270,
    /// Flipped around the vertical axis.
    Flipped,
    /// Flipped, then rotated 90° counter-clockwise.
    Flipped90,
    /// Flipped, then rotated 180°.
    Flipped180,
    /// Flipped, then rotated 270° counter-clockwise.
    Flipped270,
}

impl Transform {
    /// True when the buffer's width and height are swapped relative to the upright image.
    pub const fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::Rotate90 | Self::Rotate270 | Self::Flipped90 | Self::Flipped270
        )
    }

    /// Wire name, e.g. `normal`, `90`, `flipped-270`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Rotate90 => "90",
            Self::Rotate180 => "180",
            Self::Rotate270 => "270",
            Self::Flipped => "flipped",
            Self::Flipped90 => "flipped-90",
            Self::Flipped180 => "flipped-180",
            Self::Flipped270 => "flipped-270",
        }
    }
}

/// Options for one capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOpts {
    /// Maximum width of the returned (upright) image; smaller images are not upscaled.
    pub max_width: u32,
    /// JPEG quality, 1..=100.
    pub jpeg_quality: u8,
}

impl Default for CaptureOpts {
    fn default() -> Self {
        Self {
            max_width: 1280,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
        }
    }
}

/// A raw captured buffer.
#[derive(Debug, Clone)]
pub struct RawImage {
    /// Buffer width in pixels.
    pub width: u32,
    /// Buffer height in pixels.
    pub height: u32,
    /// Bytes per row (≥ `width * 4`).
    pub stride: u32,
    /// Pixel layout.
    pub format: PixelFormat,
    /// Transform the compositor applied.
    pub transform: Transform,
    /// `stride * height` bytes.
    pub data: Vec<u8>,
}

/// An encoded capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedImage {
    /// JPEG bytes.
    pub jpeg: Vec<u8>,
    /// Width of the JPEG.
    pub width: u32,
    /// Height of the JPEG.
    pub height: u32,
    /// Upright width of the captured buffer (physical pixels).
    pub source_width: u32,
    /// Upright height of the captured buffer (physical pixels).
    pub source_height: u32,
    /// Transform the compositor reported (already undone in `jpeg`).
    pub transform: Transform,
    /// Where the time went.
    pub timings: CaptureTimings,
}

/// Per-stage timings of one capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaptureTimings {
    /// Request to `ready` on the Wayland thread (includes the compositor's copy).
    pub capture: Duration,
    /// Reading the pixels out of the memfd.
    pub read: Duration,
    /// Downscaling.
    pub resize: Duration,
    /// Swizzle, transform and JPEG encoding.
    pub encode: Duration,
    /// End to end.
    pub total: Duration,
}

/// Image pipeline failure.
#[derive(Debug, Error)]
pub enum EncodeError {
    /// Buffer size does not match the declared geometry.
    #[error("buffer of {got} bytes is too small for {width}x{height} stride {stride}")]
    BadBuffer {
        /// Width.
        width: u32,
        /// Height.
        height: u32,
        /// Stride.
        stride: u32,
        /// Actual length.
        got: usize,
    },
    /// Resizer failure.
    #[error("resize: {0}")]
    Resize(String),
    /// JPEG encoder failure.
    #[error("jpeg: {0}")]
    Jpeg(#[from] image::ImageError),
}

/// Upright output size for an upright source of `w`×`h` and `max_width` (no upscaling).
pub fn target_size(w: u32, h: u32, max_width: u32) -> (u32, u32) {
    let max_width = max_width.max(1);
    if w <= max_width {
        return (w.max(1), h.max(1));
    }
    let th = (u64::from(h) * u64::from(max_width) + u64::from(w) / 2) / u64::from(w);
    (max_width, u32::try_from(th).unwrap_or(u32::MAX).max(1))
}

/// Converts tightly packed 4-byte pixels to RGB.
pub fn to_rgb(px: &[u8], red_first: bool) -> Vec<u8> {
    let mut rgb = vec![0u8; px.len() / 4 * 3];
    let (r, b) = if red_first { (0, 2) } else { (2, 0) };
    let (dsts, _) = rgb.as_chunks_mut::<3>();
    let (srcs, _) = px.as_chunks::<4>();
    for (dst, src) in dsts.iter_mut().zip(srcs) {
        dst[0] = src[r];
        dst[1] = src[1];
        dst[2] = src[b];
    }
    rgb
}

/// Undoes the compositor's transform on an RGB image.
pub fn untransform(img: RgbImage, t: Transform) -> RgbImage {
    match t {
        Transform::Normal => img,
        Transform::Rotate90 => imageops::rotate90(&img),
        Transform::Rotate180 => imageops::rotate180(&img),
        Transform::Rotate270 => imageops::rotate270(&img),
        Transform::Flipped => imageops::flip_horizontal(&img),
        Transform::Flipped90 => imageops::flip_horizontal(&imageops::rotate90(&img)),
        Transform::Flipped180 => imageops::flip_vertical(&img),
        Transform::Flipped270 => imageops::flip_horizontal(&imageops::rotate270(&img)),
    }
}

/// The pixels of `raw` without row padding (borrowed when there is none).
pub fn packed(raw: &RawImage) -> Result<std::borrow::Cow<'_, [u8]>, EncodeError> {
    let row = raw.width as usize * 4;
    let stride = raw.stride as usize;
    let need = stride * raw.height as usize;
    if stride < row || raw.data.len() < need {
        return Err(EncodeError::BadBuffer {
            width: raw.width,
            height: raw.height,
            stride: raw.stride,
            got: raw.data.len(),
        });
    }
    if stride == row {
        return Ok(std::borrow::Cow::Borrowed(&raw.data[..need]));
    }
    let mut out = Vec::with_capacity(row * raw.height as usize);
    for line in raw.data.chunks_exact(stride).take(raw.height as usize) {
        out.extend_from_slice(&line[..row]);
    }
    Ok(std::borrow::Cow::Owned(out))
}

/// Runs the pipeline; returns the image with `resize` and `encode` timings filled in.
pub fn encode(raw: &RawImage, opts: &CaptureOpts) -> Result<CapturedImage, EncodeError> {
    let swaps = raw.transform.swaps_axes();
    let (uw, uh) = if swaps {
        (raw.height, raw.width)
    } else {
        (raw.width, raw.height)
    };
    let (tw, th) = target_size(uw, uh, opts.max_width);
    let (bw, bh) = if swaps { (th, tw) } else { (tw, th) };

    let t_resize = Instant::now();
    let src = packed(raw)?;
    let small: std::borrow::Cow<'_, [u8]> = if (bw, bh) == (raw.width, raw.height) {
        src
    } else {
        let src_img = fir::images::ImageRef::new(raw.width, raw.height, &src, fir::PixelType::U8x4)
            .map_err(|e| EncodeError::Resize(e.to_string()))?;
        let mut dst = fir::images::Image::new(bw, bh, fir::PixelType::U8x4);
        let options = fir::ResizeOptions::new()
            .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Bilinear))
            .use_alpha(false);
        fir::Resizer::new()
            .resize(&src_img, &mut dst, &options)
            .map_err(|e| EncodeError::Resize(e.to_string()))?;
        std::borrow::Cow::Owned(dst.into_vec())
    };
    let resize = t_resize.elapsed();

    let t_encode = Instant::now();
    let rgb = to_rgb(&small, raw.format.red_first());
    let img = RgbImage::from_raw(bw, bh, rgb).ok_or(EncodeError::BadBuffer {
        width: bw,
        height: bh,
        stride: bw * 4,
        got: small.len(),
    })?;
    let img = untransform(img, raw.transform);
    let (width, height) = img.dimensions();
    let mut jpeg = Vec::with_capacity((width * height / 4) as usize);
    JpegEncoder::new_with_quality(&mut jpeg, opts.jpeg_quality.clamp(1, 100)).write_image(
        img.as_raw(),
        width,
        height,
        ExtendedColorType::Rgb8,
    )?;
    let encode = t_encode.elapsed();

    Ok(CapturedImage {
        jpeg,
        width,
        height,
        source_width: uw,
        source_height: uh,
        transform: raw.transform,
        timings: CaptureTimings {
            resize,
            encode,
            ..CaptureTimings::default()
        },
    })
}

/// A full-resolution PNG (saved screenshots).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPng {
    /// PNG bytes.
    pub png: Vec<u8>,
    /// Upright width (native pixels, never downscaled).
    pub width: u32,
    /// Upright height.
    pub height: u32,
}

/// Encodes `raw` as an upright RGB PNG at native resolution (fast
/// compression; screenshots are mostly flat UI).
pub fn encode_png(raw: &RawImage) -> Result<EncodedPng, EncodeError> {
    let src = packed(raw)?;
    let rgb = to_rgb(&src, raw.format.red_first());
    let img = RgbImage::from_raw(raw.width, raw.height, rgb).ok_or(EncodeError::BadBuffer {
        width: raw.width,
        height: raw.height,
        stride: raw.stride,
        got: raw.data.len(),
    })?;
    let img = untransform(img, raw.transform);
    let (width, height) = img.dimensions();
    let mut png = Vec::with_capacity((width * height) as usize);
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, PngFilter::Adaptive)
        .write_image(img.as_raw(), width, height, ExtendedColorType::Rgb8)?;
    Ok(EncodedPng { png, width, height })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_is_full_resolution_upright_and_lossless() {
        let mut r = raw(300, 200, 300 * 4 + 16, Transform::Normal);
        // One red pixel (BGRX) at (7, 3).
        let i = (3 * r.stride + 7 * 4) as usize;
        r.data[i..i + 4].copy_from_slice(&[0, 0, 255, 0]);
        let p = encode_png(&r).unwrap();
        assert_eq!((p.width, p.height), (300, 200));
        assert!(p.png.starts_with(b"\x89PNG"));
        let back = image::load_from_memory(&p.png).unwrap().to_rgb8();
        assert_eq!(back.dimensions(), (300, 200));
        assert_eq!(back.get_pixel(7, 3).0, [255, 0, 0]);
        assert_eq!(back.get_pixel(8, 3).0, [10, 50, 200], "exact colours");
        // Rotated buffers come out upright; nothing is downscaled.
        let p = encode_png(&raw(200, 3000, 800, Transform::Rotate90)).unwrap();
        assert_eq!((p.width, p.height), (3000, 200));
        let mut short = raw(10, 10, 40, Transform::Normal);
        short.data.truncate(10);
        assert!(encode_png(&short).is_err());
    }

    #[test]
    fn target_sizes() {
        assert_eq!(target_size(2560, 1600, 1280), (1280, 800));
        assert_eq!(target_size(1400, 960, 1280), (1280, 878));
        assert_eq!(target_size(800, 600, 1280), (800, 600));
        assert_eq!(target_size(5000, 1, 100), (100, 1));
        assert_eq!(target_size(10, 10, 0), (1, 1));
    }

    #[test]
    fn swizzles_both_orders() {
        let px = [1, 2, 3, 255, 4, 5, 6, 0];
        assert_eq!(to_rgb(&px, false), vec![3, 2, 1, 6, 5, 4]);
        assert_eq!(to_rgb(&px, true), vec![1, 2, 3, 4, 5, 6]);
    }

    fn forward(img: &RgbImage, t: Transform) -> RgbImage {
        // The transform as the compositor applies it (wl_output.transform semantics:
        // flip first, then rotate counter-clockwise).
        let flipped = matches!(
            t,
            Transform::Flipped
                | Transform::Flipped90
                | Transform::Flipped180
                | Transform::Flipped270
        );
        let base = if flipped {
            imageops::flip_horizontal(img)
        } else {
            img.clone()
        };
        match t {
            Transform::Normal | Transform::Flipped => base,
            Transform::Rotate90 | Transform::Flipped90 => imageops::rotate270(&base),
            Transform::Rotate180 | Transform::Flipped180 => imageops::rotate180(&base),
            Transform::Rotate270 | Transform::Flipped270 => imageops::rotate90(&base),
        }
    }

    #[test]
    fn untransform_inverts_every_transform() {
        let img = RgbImage::from_fn(3, 2, |x, y| {
            image::Rgb([x as u8, y as u8, (x * 10 + y) as u8])
        });
        for t in [
            Transform::Normal,
            Transform::Rotate90,
            Transform::Rotate180,
            Transform::Rotate270,
            Transform::Flipped,
            Transform::Flipped90,
            Transform::Flipped180,
            Transform::Flipped270,
        ] {
            let buf = forward(&img, t);
            assert_eq!(buf.width() != img.width(), t.swaps_axes(), "{t:?}");
            assert_eq!(untransform(buf, t), img, "{t:?}");
        }
    }

    fn raw(w: u32, h: u32, stride: u32, t: Transform) -> RawImage {
        let mut data = vec![0u8; (stride * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = (y * stride + x * 4) as usize;
                // Blue-ish BGRX pixel with a garbage X byte.
                data[i..i + 4].copy_from_slice(&[200, 50, 10, 0]);
            }
        }
        RawImage {
            width: w,
            height: h,
            stride,
            format: PixelFormat::Xrgb8888,
            transform: t,
            data,
        }
    }

    #[test]
    fn encodes_downscaled_jpeg_ignoring_x_byte() {
        let out = encode(
            &raw(400, 200, 400 * 4 + 64, Transform::Normal),
            &CaptureOpts {
                max_width: 100,
                jpeg_quality: 90,
            },
        )
        .unwrap();
        assert_eq!(
            (out.width, out.height, out.source_width, out.source_height),
            (100, 50, 400, 200)
        );
        let back = image::load_from_memory(&out.jpeg).unwrap().to_rgb8();
        assert_eq!(back.dimensions(), (100, 50));
        let p = back.get_pixel(50, 25);
        // X byte is 0, so premultiplying would have produced black.
        assert!(p[2] > 150 && p[0] < 60, "{p:?}");
    }

    #[test]
    fn rotated_buffers_come_out_upright() {
        let out = encode(
            &raw(200, 400, 800, Transform::Rotate90),
            &CaptureOpts {
                max_width: 100,
                jpeg_quality: 80,
            },
        )
        .unwrap();
        assert_eq!((out.width, out.height), (100, 50));
        assert_eq!((out.source_width, out.source_height), (400, 200));
    }

    #[test]
    fn rejects_short_buffers() {
        let mut r = raw(10, 10, 40, Transform::Normal);
        r.data.truncate(100);
        assert!(matches!(
            encode(&r, &CaptureOpts::default()),
            Err(EncodeError::BadBuffer { .. })
        ));
    }
}
