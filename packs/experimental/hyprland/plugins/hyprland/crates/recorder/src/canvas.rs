//! The fixed video size and the per-frame conversion to it.
//!
//! The size comes from the **first** frame (at most [`MAX_WIDTH`] wide, both
//! sides even for yuv420p) and stays for the whole recording. Later frames
//! of a resized window are scaled to fit and letterboxed (black bars); a
//! frame at most one pixel larger (the even rounding) is cropped instead.
//! Output pixels are `bgr0` (bytes B, G, R, X), tightly packed.

use backend_wayland::RawImage;
use backend_wayland::encode::{self, EncodeError};
use fast_image_resize as fir;
use image::{RgbaImage, imageops};

/// Default maximum video width.
pub const MAX_WIDTH: u32 = 1920;

/// Upright size of a raw buffer.
pub fn upright(raw: &RawImage) -> (u32, u32) {
    if raw.transform.swaps_axes() {
        (raw.height, raw.width)
    } else {
        (raw.width, raw.height)
    }
}

fn even(n: u32) -> u32 {
    (n & !1).max(2)
}

/// Largest size with `w`×`h`'s aspect that fits in `bw`×`bh` (never upscales).
pub fn fit_within(w: u32, h: u32, bw: u32, bh: u32) -> (u32, u32) {
    if w <= bw && h <= bh {
        return (w.max(1), h.max(1));
    }
    let (w64, h64) = (u64::from(w.max(1)), u64::from(h.max(1)));
    // Scale by the tighter of the two ratios, rounding to nearest.
    if u64::from(bw) * h64 <= u64::from(bh) * w64 {
        let nh = (h64 * u64::from(bw) + w64 / 2) / w64;
        (bw, u32::try_from(nh).unwrap_or(bh).clamp(1, bh))
    } else {
        let nw = (w64 * u64::from(bh) + h64 / 2) / h64;
        (u32::try_from(nw).unwrap_or(bw).clamp(1, bw), bh)
    }
}

/// The video frame size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Canvas {
    /// Width (even).
    pub width: u32,
    /// Height (even).
    pub height: u32,
}

impl Canvas {
    /// The size for a recording whose first frame is `raw`.
    pub fn for_first(raw: &RawImage, max_width: u32) -> Self {
        let (uw, uh) = upright(raw);
        let (w, h) = encode::target_size(uw, uh, max_width);
        Self {
            width: even(w),
            height: even(h),
        }
    }

    /// Bytes per frame.
    pub fn frame_len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    /// Converts `raw` to a `bgr0` frame of exactly this size.
    pub fn render(&self, raw: RawImage) -> Result<Vec<u8>, EncodeError> {
        let (cw, ch) = (self.width, self.height);
        let (uw, uh) = upright(&raw);
        let plain = raw.transform == backend_wayland::Transform::Normal && !raw.format.red_first();
        // Fast path: same size, upright, already bgr0 and unpadded.
        if plain && (uw, uh) == (cw, ch) && raw.stride == raw.width * 4 {
            let mut data = raw.data;
            data.truncate(self.frame_len());
            if data.len() == self.frame_len() {
                return Ok(data);
            }
            return Err(EncodeError::BadBuffer {
                width: raw.width,
                height: raw.height,
                stride: raw.stride,
                got: data.len(),
            });
        }
        // Even rounding only: crop the extra row/column instead of scaling.
        if plain && uw >= cw && uh >= ch && uw - cw <= 1 && uh - ch <= 1 {
            let src = encode::packed(&raw)?;
            let row = raw.width as usize * 4;
            let mut out = Vec::with_capacity(self.frame_len());
            for line in src.chunks_exact(row).take(ch as usize) {
                out.extend_from_slice(&line[..cw as usize * 4]);
            }
            return Ok(out);
        }
        let (fw, fh) = fit_within(uw, uh, cw, ch);
        let (bw, bh) = if raw.transform.swaps_axes() {
            (fh, fw)
        } else {
            (fw, fh)
        };
        let src = encode::packed(&raw)?;
        let mut small: Vec<u8> = if (bw, bh) == (raw.width, raw.height) {
            src.into_owned()
        } else {
            let src_img =
                fir::images::ImageRef::new(raw.width, raw.height, &src, fir::PixelType::U8x4)
                    .map_err(|e| EncodeError::Resize(e.to_string()))?;
            let mut dst = fir::images::Image::new(bw, bh, fir::PixelType::U8x4);
            let options = fir::ResizeOptions::new()
                .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Bilinear))
                .use_alpha(false);
            fir::Resizer::new()
                .resize(&src_img, &mut dst, &options)
                .map_err(|e| EncodeError::Resize(e.to_string()))?;
            dst.into_vec()
        };
        if raw.transform != backend_wayland::Transform::Normal {
            // Rotations and flips move whole 4-byte pixels; channel order is irrelevant.
            let img = RgbaImage::from_raw(bw, bh, small).ok_or(EncodeError::BadBuffer {
                width: bw,
                height: bh,
                stride: bw * 4,
                got: 0,
            })?;
            small = untransform4(img, raw.transform).into_raw();
        }
        if raw.format.red_first() {
            for px in small.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
        }
        if (fw, fh) == (cw, ch) {
            return Ok(small);
        }
        // Letterbox: black (X byte 0xff) canvas, frame centred.
        let mut out = [0u8, 0, 0, 0xff].repeat(cw as usize * ch as usize);
        let (ox, oy) = ((cw - fw) / 2, (ch - fh) / 2);
        let row = fw as usize * 4;
        for (y, line) in small.chunks_exact(row).enumerate() {
            let at = ((oy as usize + y) * cw as usize + ox as usize) * 4;
            out[at..at + row].copy_from_slice(line);
        }
        Ok(out)
    }
}

fn untransform4(img: RgbaImage, t: backend_wayland::Transform) -> RgbaImage {
    use backend_wayland::Transform as T;
    match t {
        T::Normal => img,
        T::Rotate90 => imageops::rotate90(&img),
        T::Rotate180 => imageops::rotate180(&img),
        T::Rotate270 => imageops::rotate270(&img),
        T::Flipped => imageops::flip_horizontal(&img),
        T::Flipped90 => imageops::flip_horizontal(&imageops::rotate90(&img)),
        T::Flipped180 => imageops::flip_vertical(&img),
        T::Flipped270 => imageops::flip_horizontal(&imageops::rotate270(&img)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_wayland::{PixelFormat, Transform};

    /// A `w`×`h` frame filled with one BGRX colour.
    pub(crate) fn solid(w: u32, h: u32, bgrx: [u8; 4]) -> RawImage {
        RawImage {
            width: w,
            height: h,
            stride: w * 4,
            format: PixelFormat::Xrgb8888,
            transform: Transform::Normal,
            data: bgrx.repeat((w * h) as usize),
        }
    }

    fn px(frame: &[u8], c: Canvas, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * c.width + x) * 4) as usize;
        frame[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn size_comes_from_the_first_frame_capped_and_even() {
        assert_eq!(
            Canvas::for_first(&solid(1400, 960, [0; 4]), MAX_WIDTH),
            Canvas {
                width: 1400,
                height: 960
            }
        );
        assert_eq!(
            Canvas::for_first(&solid(2560, 1664, [0; 4]), MAX_WIDTH),
            Canvas {
                width: 1920,
                height: 1248
            }
        );
        assert_eq!(
            Canvas::for_first(&solid(1401, 961, [0; 4]), MAX_WIDTH),
            Canvas {
                width: 1400,
                height: 960
            }
        );
        assert_eq!(fit_within(800, 600, 400, 400), (400, 300));
        assert_eq!(fit_within(600, 800, 400, 400), (300, 400));
        assert_eq!(fit_within(100, 50, 400, 400), (100, 50), "no upscaling");
    }

    #[test]
    fn same_size_is_passed_through_and_odd_sizes_are_cropped() {
        let c = Canvas::for_first(&solid(100, 60, [1, 2, 3, 4]), MAX_WIDTH);
        let f = c.render(solid(100, 60, [1, 2, 3, 4])).unwrap();
        assert_eq!(f.len(), c.frame_len());
        let c = Canvas::for_first(&solid(101, 61, [0; 4]), MAX_WIDTH);
        let f = c.render(solid(101, 61, [9, 8, 7, 0])).unwrap();
        assert_eq!((c.width, c.height, f.len()), (100, 60, c.frame_len()));
        assert_eq!(px(&f, c, 99, 59), [9, 8, 7, 0]);
    }

    #[test]
    fn resized_windows_are_scaled_and_letterboxed() {
        let c = Canvas {
            width: 200,
            height: 100,
        };
        // Taller window: pillarbox (bars left and right).
        let f = c.render(solid(100, 100, [200, 100, 50, 0])).unwrap();
        assert_eq!(f.len(), c.frame_len());
        assert_eq!(px(&f, c, 100, 50)[..3], [200, 100, 50]);
        assert_eq!(px(&f, c, 2, 50)[..3], [0, 0, 0], "black bar");
        // Larger window: scaled down to fit exactly.
        let f = c.render(solid(400, 200, [10, 20, 30, 0])).unwrap();
        assert_eq!(px(&f, c, 0, 0)[..3], [10, 20, 30]);
        // Smaller window: centred, not upscaled.
        let f = c.render(solid(50, 20, [5, 6, 7, 0])).unwrap();
        assert_eq!(px(&f, c, 100, 50)[..3], [5, 6, 7]);
        assert_eq!(px(&f, c, 10, 10)[..3], [0, 0, 0]);
    }

    #[test]
    fn red_first_and_rotated_buffers_become_upright_bgr0() {
        let mut r = solid(40, 20, [1, 2, 3, 0]);
        r.format = PixelFormat::Xbgr8888;
        let c = Canvas::for_first(&r, MAX_WIDTH);
        assert_eq!(px(&c.render(r).unwrap(), c, 5, 5)[..3], [3, 2, 1]);
        let mut r = solid(20, 40, [1, 2, 3, 0]);
        r.transform = Transform::Rotate90;
        let c = Canvas::for_first(&r, MAX_WIDTH);
        assert_eq!((c.width, c.height), (40, 20));
        assert_eq!(c.render(r).unwrap().len(), c.frame_len());
    }
}
