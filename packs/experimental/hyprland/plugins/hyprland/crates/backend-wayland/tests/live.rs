//! Live tests against the running compositor. Run with:
//! `cargo test -p backend-wayland --test live -- --ignored --nocapture`
//!
//! They never send input or dispatch compositor commands. The capture tests
//! pick the test apps the M0 spikes left in the agent workspace (`gents`, formerly `special:gents`) (Papers,
//! Chromium); the input test only reads the seat keymap and creates, then
//! destroys, a virtual pointer without sending any event.

use backend_wayland::{CaptureOpts, Capturer, ChordMods, InputOptions, SeatInput};

fn non_black_fraction(jpeg: &[u8]) -> f64 {
    let img = image::load_from_memory(jpeg).expect("valid jpeg").to_rgb8();
    let lit = img
        .pixels()
        .filter(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]) > 30)
        .count();
    lit as f64 / f64::from(img.width() * img.height())
}

#[test]
#[ignore = "needs a live Wayland session with the test apps"]
fn captures_test_windows() {
    let cap = Capturer::connect().expect("connect");
    let tops: Vec<_> = cap
        .toplevels()
        .into_iter()
        .filter(|t| t.app_id == "org.gnome.Papers" || t.app_id == "chromium")
        .collect();
    assert!(!tops.is_empty(), "test apps not running");
    for t in tops {
        let img = cap
            .capture_toplevel(
                &t.identifier,
                CaptureOpts {
                    max_width: 1280,
                    jpeg_quality: 80,
                },
            )
            .unwrap_or_else(|e| panic!("{}: {e}", t.identifier));
        let lit = non_black_fraction(&img.jpeg);
        println!(
            "{} {}: {}x{} -> {}x{} in {:?} ({:.0}% non-black)",
            t.identifier,
            t.app_id,
            img.source_width,
            img.source_height,
            img.width,
            img.height,
            img.timings.total,
            lit * 100.0
        );
        assert!(img.width <= 1280 && img.width > 0 && img.height > 0);
        assert!(lit > 0.2, "{} looks blank", t.identifier);
    }
}

#[test]
#[ignore = "needs a live Wayland session"]
fn unknown_toplevel_is_typed() {
    let cap = Capturer::connect().expect("connect");
    let err = cap
        .capture_toplevel("no-such-id", CaptureOpts::default())
        .unwrap_err();
    assert!(
        matches!(err, backend_wayland::CaptureError::UnknownToplevel(_)),
        "{err}"
    );
}

#[test]
#[ignore = "needs a live Wayland session"]
fn reads_the_seat_keymap_without_sending_input() {
    let seat = SeatInput::connect(InputOptions::default()).expect("connect");
    let km = seat.keymap();
    println!(
        "layouts {:?}, {} bytes, idle watch {}",
        km.index.layouts(),
        km.raw.len(),
        seat.idle_watch()
    );
    assert!(!km.index.layouts().is_empty());
    assert_eq!(
        km.index.text("Hello, World!").expect("sample text").len(),
        13
    );
    let ctrl_l = km
        .index
        .chord(
            ChordMods {
                ctrl: true,
                ..ChordMods::default()
            },
            "l",
        )
        .expect("ctrl+l");
    assert_eq!(ctrl_l.mods & 0x04, 0x04);
    // Created and dropped without any motion, button or axis event.
    drop(seat.pointer().expect("virtual pointer"));
    assert!(seat.is_alive());
}
