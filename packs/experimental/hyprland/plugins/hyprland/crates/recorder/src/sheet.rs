//! The contact sheet: up to [`SHEET_FRAMES`] evenly spaced frames of a
//! recording tiled into one JPEG, so the agent can check what was recorded
//! without the video.
//!
//! The length of a recording is not known in advance, so [`Sampler`] keeps a
//! small reservoir of thumbnails taken every `stride` frames; when it is
//! full, every other one is dropped and the stride doubles. The last frame
//! is kept as raw bytes (shared with the encoder, no copy) and thumbnailed
//! only at the end. Memory stays at a dozen tile-sized thumbnails.

use fast_image_resize as fir;
use image::{ExtendedColorType, ImageEncoder, RgbImage, codecs::jpeg::JpegEncoder};
use std::sync::Arc;

/// Frames on a sheet.
pub const SHEET_FRAMES: usize = 6;
/// Maximum sheet width.
pub const SHEET_MAX_WIDTH: u32 = 1280;
/// Columns on a sheet.
const COLUMNS: u32 = 3;
/// Gap between tiles (dark grey).
const GAP: u32 = 4;
/// Reservoir size (twice the sheet, so the final pick stays even).
const RESERVOIR: usize = SHEET_FRAMES * 2;

/// A finished contact sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactSheet {
    /// JPEG bytes.
    pub jpeg: Vec<u8>,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// Time of each tile (ms from the start), in tile order.
    pub frames_ms: Vec<u64>,
}

/// Tile size for a `w`×`h` video on a sheet at most `max_width` wide.
pub fn tile_size(w: u32, h: u32, max_width: u32) -> (u32, u32) {
    let tw = ((max_width.saturating_sub(GAP * (COLUMNS - 1))) / COLUMNS).max(1);
    if w <= tw {
        return (w.max(1), h.max(1));
    }
    let th = (u64::from(h) * u64::from(tw) + u64::from(w) / 2) / u64::from(w.max(1));
    (tw, u32::try_from(th).unwrap_or(1).max(1))
}

/// Downscales one `bgr0` frame to an RGB thumbnail.
pub fn thumbnail(frame: &[u8], w: u32, h: u32, tw: u32, th: u32) -> Option<RgbImage> {
    let small: Vec<u8> = if (tw, th) == (w, h) {
        frame.to_vec()
    } else {
        let src = fir::images::ImageRef::new(w, h, frame, fir::PixelType::U8x4).ok()?;
        let mut dst = fir::images::Image::new(tw, th, fir::PixelType::U8x4);
        let options = fir::ResizeOptions::new()
            .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Bilinear))
            .use_alpha(false);
        fir::Resizer::new().resize(&src, &mut dst, &options).ok()?;
        dst.into_vec()
    };
    RgbImage::from_raw(tw, th, backend_wayland::encode::to_rgb(&small, false))
}

/// Picks `k` evenly spaced indices out of `n` (first and last included).
pub fn even_picks(n: usize, k: usize) -> Vec<usize> {
    if n <= k {
        return (0..n).collect();
    }
    if k <= 1 {
        return vec![0];
    }
    (0..k).map(|i| i * (n - 1) / (k - 1)).collect()
}

/// Tiles same-sized thumbnails into rows of up to three and encodes a JPEG.
pub fn tile(thumbs: &[RgbImage], quality: u8) -> Option<(Vec<u8>, u32, u32)> {
    let first = thumbs.first()?;
    let (tw, th) = first.dimensions();
    let n = u32::try_from(thumbs.len()).ok()?;
    let cols = match n {
        4 => 2,
        n => n.min(COLUMNS),
    };
    let rows = n.div_ceil(cols);
    let (w, h) = (cols * tw + (cols - 1) * GAP, rows * th + (rows - 1) * GAP);
    let mut sheet = RgbImage::from_pixel(w, h, image::Rgb([32, 32, 32]));
    for (i, t) in (0u32..).zip(thumbs) {
        let (x, y) = ((i % cols) * (tw + GAP), (i / cols) * (th + GAP));
        image::imageops::replace(&mut sheet, t, i64::from(x), i64::from(y));
    }
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, quality)
        .write_image(sheet.as_raw(), w, h, ExtendedColorType::Rgb8)
        .ok()?;
    Some((jpeg, w, h))
}

/// Keeps evenly spaced thumbnails of a running recording.
pub struct Sampler {
    width: u32,
    height: u32,
    tile: (u32, u32),
    stride: u64,
    kept: Vec<(u64, u64, RgbImage)>,
    last: Option<(u64, u64, Arc<Vec<u8>>)>,
}

impl Sampler {
    /// For a `width`×`height` video and a sheet at most `max_width` wide.
    pub fn new(width: u32, height: u32, max_width: u32) -> Self {
        Self {
            width,
            height,
            tile: tile_size(width, height, max_width),
            stride: 1,
            kept: Vec::with_capacity(RESERVOIR + 1),
            last: None,
        }
    }

    /// Offers frame number `index` (0-based, in write order) taken at `ms`.
    pub fn offer(&mut self, index: u64, ms: u64, frame: &Arc<Vec<u8>>) {
        self.last = Some((index, ms, Arc::clone(frame)));
        if !index.is_multiple_of(self.stride) {
            return;
        }
        let (tw, th) = self.tile;
        if let Some(t) = thumbnail(frame, self.width, self.height, tw, th) {
            self.kept.push((index, ms, t));
        }
        if self.kept.len() >= RESERVOIR {
            let mut i = 0;
            self.kept.retain(|_| {
                i += 1;
                i % 2 == 1
            });
            self.stride *= 2;
        }
    }

    /// The frame indices currently kept (for tests).
    pub fn kept_indices(&self) -> Vec<u64> {
        self.kept.iter().map(|(i, _, _)| *i).collect()
    }

    /// Builds the sheet: up to [`SHEET_FRAMES`] evenly spaced frames, the
    /// first and the last included.
    pub fn finish(mut self) -> Option<ContactSheet> {
        if let Some((i, ms, frame)) = self.last.take()
            && self.kept.last().is_none_or(|(k, _, _)| *k != i)
        {
            let (tw, th) = self.tile;
            if let Some(t) = thumbnail(&frame, self.width, self.height, tw, th) {
                self.kept.push((i, ms, t));
            }
        }
        let picks = even_picks(self.kept.len(), SHEET_FRAMES);
        let frames_ms = picks.iter().map(|&p| self.kept[p].1).collect();
        let thumbs: Vec<RgbImage> = picks.iter().map(|&p| self.kept[p].2.clone()).collect();
        let (jpeg, width, height) = tile(&thumbs, 80)?;
        Some(ContactSheet {
            jpeg,
            width,
            height,
            frames_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32, v: u8) -> Arc<Vec<u8>> {
        Arc::new([v, v, v, 0].repeat((w * h) as usize))
    }

    #[test]
    fn picks_are_even_and_include_both_ends() {
        assert_eq!(even_picks(3, 6), [0, 1, 2]);
        assert_eq!(even_picks(12, 6), [0, 2, 4, 6, 8, 11]);
        assert_eq!(even_picks(7, 6), [0, 1, 2, 3, 4, 6]);
        assert_eq!(even_picks(0, 6), Vec::<usize>::new());
        assert_eq!(even_picks(5, 1), [0]);
    }

    #[test]
    fn tiles_fit_the_sheet_width() {
        assert_eq!(tile_size(1400, 960, 1280), (424, 291));
        assert_eq!(
            tile_size(300, 200, 1280),
            (300, 200),
            "small videos keep their size"
        );
        let t = |n: usize| vec![RgbImage::new(424, 291); n];
        let dims = |n| {
            let (jpeg, w, h) = tile(&t(n), 80).unwrap();
            let back = image::load_from_memory(&jpeg).unwrap();
            assert_eq!((back.width(), back.height()), (w, h));
            (w, h)
        };
        assert_eq!(dims(6), (3 * 424 + 8, 2 * 291 + 4));
        assert!(dims(6).0 <= SHEET_MAX_WIDTH);
        assert_eq!(dims(4), (2 * 424 + 4, 2 * 291 + 4));
        assert_eq!(dims(2), (2 * 424 + 4, 291));
        assert_eq!(dims(1), (424, 291));
        assert!(tile(&[], 80).is_none());
    }

    #[test]
    fn sampler_keeps_a_bounded_evenly_spaced_reservoir() {
        let (w, h) = (64, 32);
        let mut s = Sampler::new(w, h, SHEET_MAX_WIDTH);
        for i in 0..100u64 {
            s.offer(i, i * 100, &frame(w, h, (i % 250) as u8));
            assert!(s.kept_indices().len() < RESERVOIR);
        }
        let kept = s.kept_indices();
        assert_eq!(kept[0], 0);
        let gaps: Vec<u64> = kept.windows(2).map(|p| p[1] - p[0]).collect();
        assert!(gaps.iter().all(|g| *g == gaps[0]), "even spacing: {kept:?}");
        let sheet = s.finish().unwrap();
        assert_eq!(sheet.frames_ms.len(), SHEET_FRAMES);
        assert_eq!(sheet.frames_ms[0], 0);
        assert_eq!(
            *sheet.frames_ms.last().unwrap(),
            9_900,
            "last frame included"
        );
        assert_eq!((sheet.width, sheet.height), (3 * 64 + 8, 2 * 32 + 4));
        // A short recording shows every frame.
        let mut s = Sampler::new(w, h, SHEET_MAX_WIDTH);
        for i in 0..2u64 {
            s.offer(i, i * 100, &frame(w, h, 9));
        }
        assert_eq!(s.finish().unwrap().frames_ms, [0, 100]);
        assert!(Sampler::new(w, h, SHEET_MAX_WIDTH).finish().is_none());
    }
}
