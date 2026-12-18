//! Geometry and the snapshot-image → desktop coordinate mapping (design §5, `@x,y`).
//!
//! Desktop coordinates are Hyprland layout (logical) pixels. A snapshot image
//! covers exactly one window rectangle (or one monitor for full-monitor pilot
//! captures), so image pixels map onto that rectangle per axis. The monitor
//! scale is recorded so a scale change also invalidates the mapping.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Largest accepted image dimension and image coordinate.
pub const MAX_IMAGE_DIM: u32 = 16_384;
/// Largest accepted monitor scale.
pub const MAX_MONITOR_SCALE: f64 = 8.0;

/// An axis-aligned rectangle in desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

impl Rect {
    /// Builds a rectangle.
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// True when every edge of `other` is within `tol` pixels of this one.
    pub fn approx_eq(&self, other: &Rect, tol: u32) -> bool {
        let near = |a: i64, b: i64| a.abs_diff(b) <= u64::from(tol);
        near(self.x.into(), other.x.into())
            && near(self.y.into(), other.y.into())
            && near(self.w.into(), other.w.into())
            && near(self.h.into(), other.h.into())
    }

    /// True when the point lies inside the half-open rectangle.
    pub fn contains(&self, p: DesktopPoint) -> bool {
        let (x0, y0) = (f64::from(self.x), f64::from(self.y));
        p.x >= x0 && p.y >= y0 && p.x < x0 + f64::from(self.w) && p.y < y0 + f64::from(self.h)
    }
}

impl fmt::Display for Rect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{},{} {}x{}]", self.x, self.y, self.w, self.h)
    }
}

/// A pixel of a snapshot image, written `@x,y` in commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImagePoint {
    /// Column, from the left edge.
    pub x: u32,
    /// Row, from the top edge.
    pub y: u32,
}

impl fmt::Display for ImagePoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@{},{}", self.x, self.y)
    }
}

impl FromStr for ImagePoint {
    type Err = CoordError;

    /// Parses `@x,y` with plain decimal coordinates in `0..MAX_IMAGE_DIM`.
    fn from_str(s: &str) -> Result<Self, CoordError> {
        let bad = || CoordError::BadPoint(s.to_owned());
        let (x, y) = s
            .strip_prefix('@')
            .and_then(|r| r.split_once(','))
            .ok_or_else(bad)?;
        let num = |t: &str| -> Result<u32, CoordError> {
            let canonical = !t.is_empty()
                && t.bytes().all(|b| b.is_ascii_digit())
                && (t == "0" || !t.starts_with('0'));
            match t.parse::<u32>() {
                Ok(v) if canonical && v < MAX_IMAGE_DIM => Ok(v),
                _ => Err(bad()),
            }
        };
        Ok(Self {
            x: num(x)?,
            y: num(y)?,
        })
    }
}

/// A point in desktop (layout) pixels; fractional so virtual pointers can be precise.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesktopPoint {
    /// Horizontal position.
    pub x: f64,
    /// Vertical position.
    pub y: f64,
}

/// The live state of the window a mapping is checked against before acting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveWindow {
    /// Current window geometry in desktop pixels.
    pub geometry: Rect,
    /// Current scale of the window's monitor.
    pub monitor_scale: f64,
}

/// How a snapshot image maps onto the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ImageMap {
    /// Captured rectangle (window or monitor) in desktop pixels at capture time.
    pub window: Rect,
    /// Monitor scale at capture time (physical / logical pixels).
    pub monitor_scale: f64,
    /// Width of the (possibly downscaled) image.
    pub image_width: u32,
    /// Height of the (possibly downscaled) image.
    pub image_height: u32,
}

/// Errors from geometry parsing and mapping.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum CoordError {
    /// The text is not a valid `@x,y` point.
    #[error("invalid point {0:?}: expected @x,y with integers below {MAX_IMAGE_DIM}")]
    BadPoint(String),
    /// The map itself is unusable.
    #[error("invalid image map: {0}")]
    BadMap(&'static str),
    /// The point lies outside the snapshot image.
    #[error("{point} is outside the {width}x{height} snapshot image")]
    OutOfImage {
        /// Offending point.
        point: ImagePoint,
        /// Image width.
        width: u32,
        /// Image height.
        height: u32,
    },
    /// The desktop point lies outside the captured rectangle.
    #[error("desktop point ({x}, {y}) is outside the captured window")]
    OutsideWindow {
        /// Horizontal position.
        x: f64,
        /// Vertical position.
        y: f64,
    },
    /// The window moved or resized since the snapshot.
    #[error("window moved or resized since the snapshot ({expected} → {found}); re-observe")]
    WindowMoved {
        /// Geometry at snapshot time.
        expected: Rect,
        /// Live geometry.
        found: Rect,
    },
    /// The monitor scale changed since the snapshot.
    #[error("monitor scale changed since the snapshot ({expected} → {found}); re-observe")]
    ScaleChanged {
        /// Scale at snapshot time.
        expected: f64,
        /// Live scale.
        found: f64,
    },
}

fn valid_scale(s: f64) -> bool {
    s.is_finite() && s > 0.0 && s <= MAX_MONITOR_SCALE
}

impl ImageMap {
    /// Builds a map from the captured rectangle and the final image size.
    pub fn new(
        window: Rect,
        monitor_scale: f64,
        image_width: u32,
        image_height: u32,
    ) -> Result<Self, CoordError> {
        let map = Self {
            window,
            monitor_scale,
            image_width,
            image_height,
        };
        map.validate()?;
        Ok(map)
    }

    /// Builds a map from the captured rectangle and a downscale factor applied
    /// to the physical capture (`image = window × monitor_scale × image_scale`).
    pub fn from_scale(
        window: Rect,
        monitor_scale: f64,
        image_scale: f64,
    ) -> Result<Self, CoordError> {
        if !valid_scale(monitor_scale)
            || !(image_scale.is_finite() && image_scale > 0.0 && image_scale <= 1.0)
        {
            return Err(CoordError::BadMap(
                "scales must be finite and positive; image_scale ≤ 1",
            ));
        }
        let dim = |logical: u32| {
            let v = (f64::from(logical) * monitor_scale * image_scale)
                .round()
                .max(1.0);
            if v >= f64::from(MAX_IMAGE_DIM) {
                MAX_IMAGE_DIM
            } else {
                v as u32
            }
        };
        Self::new(window, monitor_scale, dim(window.w), dim(window.h))
    }

    /// Checks dimensions and scale.
    pub fn validate(&self) -> Result<(), CoordError> {
        if self.window.w == 0 || self.window.h == 0 {
            return Err(CoordError::BadMap("window has zero size"));
        }
        if !(1..=MAX_IMAGE_DIM).contains(&self.image_width)
            || !(1..=MAX_IMAGE_DIM).contains(&self.image_height)
        {
            return Err(CoordError::BadMap("image dimensions out of range"));
        }
        if !valid_scale(self.monitor_scale) {
            return Err(CoordError::BadMap(
                "monitor scale must be finite and in (0, 8]",
            ));
        }
        Ok(())
    }

    /// Effective downscale of the image relative to the physical capture
    /// (horizontal axis), e.g. `0.5` when a 2560 px buffer became 1280 px.
    pub fn image_scale(&self) -> f64 {
        f64::from(self.image_width) / (f64::from(self.window.w) * self.monitor_scale)
    }

    /// Maps the centre of image pixel `p` to desktop pixels.
    pub fn to_desktop(&self, p: ImagePoint) -> Result<DesktopPoint, CoordError> {
        self.validate()?;
        if p.x >= self.image_width || p.y >= self.image_height {
            return Err(CoordError::OutOfImage {
                point: p,
                width: self.image_width,
                height: self.image_height,
            });
        }
        let axis = |origin: i32, logical: u32, image: u32, v: u32| {
            f64::from(origin) + (f64::from(v) + 0.5) * f64::from(logical) / f64::from(image)
        };
        Ok(DesktopPoint {
            x: axis(self.window.x, self.window.w, self.image_width, p.x),
            y: axis(self.window.y, self.window.h, self.image_height, p.y),
        })
    }

    /// Maps a desktop point inside the captured rectangle to the image pixel containing it.
    pub fn to_image(&self, d: DesktopPoint) -> Result<ImagePoint, CoordError> {
        self.validate()?;
        if !self.window.contains(d) {
            return Err(CoordError::OutsideWindow { x: d.x, y: d.y });
        }
        let axis = |origin: i32, logical: u32, image: u32, v: f64| {
            let px = ((v - f64::from(origin)) * f64::from(image) / f64::from(logical)).floor();
            (px.max(0.0) as u32).min(image - 1)
        };
        Ok(ImagePoint {
            x: axis(self.window.x, self.window.w, self.image_width, d.x),
            y: axis(self.window.y, self.window.h, self.image_height, d.y),
        })
    }

    /// Maps `p` after checking that the window has not moved, resized or
    /// changed monitor scale since the snapshot.
    pub fn map_checked(
        &self,
        p: ImagePoint,
        live: &LiveWindow,
    ) -> Result<DesktopPoint, CoordError> {
        if live.geometry != self.window {
            return Err(CoordError::WindowMoved {
                expected: self.window,
                found: live.geometry,
            });
        }
        if (live.monitor_scale - self.monitor_scale).abs() > 1e-6 {
            return Err(CoordError::ScaleChanged {
                expected: self.monitor_scale,
                found: live.monitor_scale,
            });
        }
        self.to_desktop(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn map() -> ImageMap {
        // 1600x1000 logical window at scale 2, downscaled to 1280 wide.
        ImageMap::from_scale(Rect::new(100, 50, 1600, 1000), 2.0, 0.4).unwrap()
    }

    #[test]
    fn from_scale_computes_dims() {
        let m = map();
        assert_eq!((m.image_width, m.image_height), (1280, 800));
        assert!((m.image_scale() - 0.4).abs() < 1e-9);
    }

    #[test]
    fn maps_corners_and_centre() {
        let m = map();
        let d = m.to_desktop(ImagePoint { x: 0, y: 0 }).unwrap();
        assert_eq!((d.x, d.y), (100.625, 50.625));
        let d = m.to_desktop(ImagePoint { x: 640, y: 400 }).unwrap();
        assert_eq!((d.x, d.y), (900.625, 550.625));
        let d = m.to_desktop(ImagePoint { x: 1279, y: 799 }).unwrap();
        assert!(m.window.contains(d));
    }

    #[test]
    fn rejects_out_of_image_and_outside_window() {
        let m = map();
        assert!(matches!(
            m.to_desktop(ImagePoint { x: 1280, y: 0 }),
            Err(CoordError::OutOfImage { .. })
        ));
        assert!(matches!(
            m.to_image(DesktopPoint { x: 99.9, y: 60.0 }),
            Err(CoordError::OutsideWindow { .. })
        ));
        assert!(matches!(
            m.to_image(DesktopPoint { x: 1700.0, y: 60.0 }),
            Err(CoordError::OutsideWindow { .. })
        ));
    }

    #[test]
    fn map_checked_rejects_moves_resizes_and_scale_changes() {
        let m = map();
        let p = ImagePoint { x: 10, y: 10 };
        let live = LiveWindow {
            geometry: m.window,
            monitor_scale: 2.0,
        };
        assert!(m.map_checked(p, &live).is_ok());
        let moved = LiveWindow {
            geometry: Rect { x: 101, ..m.window },
            ..live
        };
        assert!(matches!(
            m.map_checked(p, &moved),
            Err(CoordError::WindowMoved { .. })
        ));
        let resized = LiveWindow {
            geometry: Rect {
                w: 1599,
                ..m.window
            },
            ..live
        };
        assert!(matches!(
            m.map_checked(p, &resized),
            Err(CoordError::WindowMoved { .. })
        ));
        let rescaled = LiveWindow {
            monitor_scale: 1.5,
            ..live
        };
        assert!(matches!(
            m.map_checked(p, &rescaled),
            Err(CoordError::ScaleChanged { .. })
        ));
    }

    #[test]
    fn rejects_bad_maps() {
        assert!(ImageMap::new(Rect::new(0, 0, 0, 10), 1.0, 10, 10).is_err());
        assert!(ImageMap::new(Rect::new(0, 0, 10, 10), f64::NAN, 10, 10).is_err());
        assert!(ImageMap::new(Rect::new(0, 0, 10, 10), 1.0, 0, 10).is_err());
        assert!(ImageMap::from_scale(Rect::new(0, 0, 10, 10), 1.0, 1.5).is_err());
    }

    #[test]
    fn parses_points() {
        assert_eq!(
            "@3,40".parse::<ImagePoint>().unwrap(),
            ImagePoint { x: 3, y: 40 }
        );
        assert_eq!(
            "@0,0".parse::<ImagePoint>().unwrap(),
            ImagePoint { x: 0, y: 0 }
        );
        for bad in [
            "3,4", "@3", "@3,", "@-1,2", "@03,4", "@1,2,3", "@16384,0", "@+1,2", "@ 1,2",
        ] {
            assert!(bad.parse::<ImagePoint>().is_err(), "{bad}");
        }
    }

    #[test]
    fn rect_approx_eq() {
        let r = Rect::new(10, 10, 100, 50);
        assert!(r.approx_eq(&Rect::new(12, 8, 98, 52), 2));
        assert!(!r.approx_eq(&Rect::new(13, 10, 100, 50), 2));
    }

    fn arb_map() -> impl Strategy<Value = ImageMap> {
        (
            -5000i32..5000,
            -5000i32..5000,
            1u32..4000,
            1u32..4000,
            prop::sample::select(vec![1.0, 1.25, 1.5, 1.6, 2.0, 3.0]),
            1u32..=2560,
            1u32..=2560,
        )
            .prop_map(|(x, y, w, h, s, iw, ih)| {
                ImageMap::new(Rect::new(x, y, w, h), s, iw, ih).unwrap()
            })
    }

    proptest! {
        #[test]
        fn image_to_desktop_to_image_is_identity(m in arb_map(), fx in 0.0f64..1.0, fy in 0.0f64..1.0) {
            let p = ImagePoint { x: (fx * f64::from(m.image_width)) as u32, y: (fy * f64::from(m.image_height)) as u32 };
            let d = m.to_desktop(p).unwrap();
            prop_assert!(m.window.contains(d));
            prop_assert_eq!(m.to_image(d).unwrap(), p);
        }

        #[test]
        fn desktop_to_image_to_desktop_stays_within_a_pixel(m in arb_map(), fx in 0.0f64..1.0, fy in 0.0f64..1.0) {
            let d = DesktopPoint {
                x: f64::from(m.window.x) + fx * f64::from(m.window.w),
                y: f64::from(m.window.y) + fy * f64::from(m.window.h),
            };
            let back = m.to_desktop(m.to_image(d).unwrap()).unwrap();
            let px_w = f64::from(m.window.w) / f64::from(m.image_width);
            let px_h = f64::from(m.window.h) / f64::from(m.image_height);
            prop_assert!((back.x - d.x).abs() <= px_w * 0.5 + 1e-6);
            prop_assert!((back.y - d.y).abs() <= px_h * 0.5 + 1e-6);
        }

        #[test]
        fn any_geometry_change_is_rejected(m in arb_map(), dx in -3i32..=3, dw in 0u32..=3) {
            prop_assume!(dx != 0 || dw != 0);
            let g = Rect { x: m.window.x + dx, w: m.window.w + dw, ..m.window };
            let live = LiveWindow { geometry: g, monitor_scale: m.monitor_scale };
            let moved = matches!(m.map_checked(ImagePoint { x: 0, y: 0 }, &live), Err(CoordError::WindowMoved { .. }));
            prop_assert!(moved);
        }

        #[test]
        fn point_display_round_trips(x in 0u32..MAX_IMAGE_DIM, y in 0u32..MAX_IMAGE_DIM) {
            let p = ImagePoint { x, y };
            prop_assert_eq!(p.to_string().parse::<ImagePoint>().unwrap(), p);
        }
    }
}
