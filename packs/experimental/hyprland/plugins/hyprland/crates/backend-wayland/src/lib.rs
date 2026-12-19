//! Wayland backend of `gents-desktop` (design §8): observe (M4) and pilot input (M6).
//!
//! - [`discovery`]: find the compositor socket without `WAYLAND_DISPLAY`.
//! - [`capture`]: [`Capturer`], a long-lived connection that keeps the
//!   foreign-toplevel list current and captures toplevels or outputs with
//!   `ext-image-copy-capture-v1` into a memfd-backed `wl_shm` buffer. Blocking
//!   API backed by a dedicated event thread; call it from `spawn_blocking`.
//!   [`CaptureStream`] keeps one session open for recordings.
//! - [`encode`]: the pure downscale + JPEG pipeline.
//! - [`shm`]: the memfd buffer (no `unsafe`: pixels are read back with `pread`).
//! - [`input`]: pilot input: [`SeatInput`] (one connection + thread per pilot
//!   lease) with a [`VirtualPointer`], a [`VirtualKeyboard`] carrying the
//!   seat's own keymap, the [`KeymapIndex`] text/chord mapper and
//!   operator-activity detection (input-idle notification).

pub mod capture;
pub mod discovery;
pub mod encode;
pub mod input;
pub mod shm;

pub use capture::{
    CaptureError, CaptureStream, CaptureTarget, Capturer, OutputInfo, StreamFrame, ToplevelInfo,
};
pub use discovery::{DiscoveryError, find_socket};
pub use encode::{
    CaptureOpts, CaptureTimings, CapturedImage, EncodedPng, PixelFormat, RawImage, Transform,
};
pub use input::{
    ChordMods, InputError, InputOptions, KeyStroke, KeymapError, KeymapIndex, LayoutBox,
    PointerButton, SeatInput, SeatKeymap, VirtualKeyboard, VirtualPointer,
};
