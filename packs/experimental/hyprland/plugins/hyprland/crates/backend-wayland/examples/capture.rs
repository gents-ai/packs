//! Live capture check.
//!
//! ```sh
//! cargo run --release -p backend-wayland --example capture -- [--out DIR] [--repeat N] [--max-width W] TARGET...
//! ```
//! `TARGET` is a foreign-toplevel identifier (Hyprland `stableId`, e.g. `18000016`)
//! or `output:NAME` (e.g. `output:eDP-1`). With no target it only lists toplevels and outputs.

use std::time::Duration;

use backend_wayland::{CaptureOpts, CaptureTarget, Capturer};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (mut out, mut repeat, mut opts, mut targets) =
        (None, 1usize, CaptureOpts::default(), Vec::new());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out = args.next(),
            "--repeat" => repeat = args.next().ok_or("--repeat N")?.parse()?,
            "--max-width" => opts.max_width = args.next().ok_or("--max-width W")?.parse()?,
            "--quality" => opts.jpeg_quality = args.next().ok_or("--quality Q")?.parse()?,
            t => targets.push(t.to_owned()),
        }
    }
    let t0 = std::time::Instant::now();
    let cap = Capturer::connect()?.with_timeout(Duration::from_secs(5));
    println!(
        "connected to {} in {:?}",
        cap.socket_path().display(),
        t0.elapsed()
    );
    for t in cap.toplevels() {
        println!(
            "toplevel {} app={} title={:?}",
            t.identifier,
            t.app_id,
            t.title.chars().take(48).collect::<String>()
        );
    }
    for o in cap.outputs() {
        println!("output {} ({})", o.name, o.description);
    }
    for target in targets {
        let tgt = match target.strip_prefix("output:") {
            Some(name) => CaptureTarget::Output(name.to_owned()),
            None => CaptureTarget::Toplevel(target.clone()),
        };
        for i in 0..repeat {
            match cap.capture(tgt.clone(), opts) {
                Ok(img) => {
                    let t = img.timings;
                    println!(
                        "{target} #{i}: {}x{} -> {}x{} jpeg={}B transform={} | total={:?} capture={:?} read={:?} resize={:?} encode={:?}",
                        img.source_width,
                        img.source_height,
                        img.width,
                        img.height,
                        img.jpeg.len(),
                        img.transform.as_str(),
                        t.total,
                        t.capture,
                        t.read,
                        t.resize,
                        t.encode
                    );
                    if let (Some(dir), 0) = (&out, i) {
                        let path = format!("{dir}/capture-{}.jpg", target.replace([':', '/'], "_"));
                        std::fs::write(&path, &img.jpeg)?;
                        println!("  saved {path}");
                    }
                }
                Err(e) => println!("{target} #{i}: error: {e}"),
            }
        }
    }
    Ok(())
}
