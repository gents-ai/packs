//! Read-only probe of the pilot input path. It **never sends input**: it
//! binds the seat and the virtual-input managers, reads the seat keymap,
//! resolves sample text and chords against it, creates and immediately
//! destroys one virtual pointer (no events), and optionally watches the
//! input-idle notification to see the operator's own activity.
//!
//! `cargo run -p backend-wayland --example input_probe -- [watch-seconds] [text]`

use std::time::{Duration, Instant};

use backend_wayland::{ChordMods, InputOptions, SeatInput};

fn main() {
    let mut args = std::env::args().skip(1);
    let watch: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(0);
    let sample = args.next().unwrap_or_else(|| "Hello, World!".to_owned());

    let t = Instant::now();
    let seat = match SeatInput::connect(InputOptions::default()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("connect failed: {e}");
            std::process::exit(1);
        }
    };
    let km = seat.keymap();
    println!("connected in {:?}", t.elapsed());
    println!(
        "keymap: {} bytes, layouts {:?}, {} group(s)",
        km.raw.len(),
        km.index.layouts(),
        km.index.groups()
    );
    println!("idle watch: {}", seat.idle_watch());
    match km.index.text(&sample) {
        Ok(strokes) => println!("text {sample:?} -> {} strokes: {strokes:?}", strokes.len()),
        Err(e) => println!("text {sample:?} -> error: {e}"),
    }
    for (mods, key) in [
        (
            ChordMods {
                ctrl: true,
                ..ChordMods::default()
            },
            "l",
        ),
        (ChordMods::default(), "Return"),
    ] {
        println!("chord {mods:?}+{key} -> {:?}", km.index.chord(mods, key));
    }
    println!(
        "unreachable probe: {:?}",
        km.index.text("é€✓").err().map(|e| e.to_string())
    );

    // Create and immediately destroy a virtual pointer: no motion, no button.
    let t = Instant::now();
    match seat.pointer() {
        Ok(p) => {
            drop(p);
            println!("virtual pointer created and destroyed in {:?}", t.elapsed());
        }
        Err(e) => println!("virtual pointer: {e}"),
    }

    if watch > 0 && seat.idle_watch() {
        println!("watching operator activity for {watch} s (read-only)…");
        let end = Instant::now() + Duration::from_secs(watch);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_secs(1));
            println!(
                "  foreign input events in the last second: {:?} (idled/resumed so far: {:?})",
                seat.take_foreign_activity(),
                seat.idle_events()
            );
        }
    }
    println!("alive at exit: {}", seat.is_alive());
}
