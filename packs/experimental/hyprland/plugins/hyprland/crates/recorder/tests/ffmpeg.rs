//! Records frames from a fake source into a real `ffmpeg` and checks the
//! result with `ffprobe`. Skipped (passes with a note) without ffmpeg.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use recorder::ffmpeg::{self, Codec, FfmpegSink};
use recorder::testing::FakeSource;
use recorder::{EndReason, FrameSink, Settings, SinkFactory, paths};

fn tools() -> Option<(PathBuf, Codec)> {
    let path = std::env::var_os("PATH");
    let ff = ffmpeg::find_ffmpeg(path.as_deref())?;
    ffmpeg::find_on_path("ffprobe", path.as_deref())?;
    let codec = ffmpeg::probe(&ff).ok()?.codec?;
    Some((ff, codec))
}

fn sink(ff: PathBuf, codec: Codec, fps: u32, out: PathBuf) -> SinkFactory {
    Box::new(move |w, h| {
        FfmpegSink::spawn(&ff, &ffmpeg::argv(codec, w, h, fps, &out))
            .map(|s| Box::new(s) as Box<dyn FrameSink>)
            .map_err(|e| e.to_string())
    })
}

/// `(codec, width, height, frames)` as ffprobe decodes them.
fn probe(file: &Path) -> (String, u32, u32, u64) {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_frames",
            "-show_entries",
            "stream=codec_name,width,height,nb_read_frames",
            "-of",
            "csv=p=0",
        ])
        .arg(file)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ffprobe failed on {}: {}",
        file.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    let f: Vec<&str> = text.trim().split(',').collect();
    assert_eq!(f.len(), 4, "{text}");
    (
        f[0].to_owned(),
        f[1].parse().unwrap(),
        f[2].parse().unwrap(),
        f[3].parse().unwrap(),
    )
}

fn new_file(dir: &Path, name: &str, codec: Codec) -> PathBuf {
    let (p, _) = paths::create_file(dir, &format!("{name}.{}", codec.extension())).unwrap();
    p
}

#[test]
fn records_a_fake_source_into_a_valid_video() {
    let Some((ff, codec)) = tools() else {
        eprintln!("skipped: ffmpeg/ffprobe with libx264 or libvpx-vp9 not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let out = new_file(dir.path(), "two-seconds", codec);
    let rec = recorder::start(
        Box::new(FakeSource::moving(641, 361)),
        sink(ff, codec, 10, out.clone()),
        Settings {
            fps: 10,
            max_duration: Duration::from_secs(2),
            ..Settings::default()
        },
    )
    .unwrap();
    let o = rec.wait();
    assert_eq!(o.ended_by, EndReason::MaxDuration);
    assert_eq!(o.error, None);
    assert_eq!(o.slots, 20);
    let (name, w, h, frames) = probe(&out);
    assert_eq!(name, codec.name());
    assert_eq!((w, h), (640, 360), "even size from the first frame");
    assert_eq!(frames, o.frames, "every written frame is in the file");
    assert!((17..=20).contains(&frames), "about fps × seconds: {frames}");
    assert_eq!(
        std::fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o600,
        "ffmpeg -y keeps the 0600 file"
    );
    let sheet = o.sheet.unwrap();
    assert!(image_ok(&sheet.jpeg));
}

fn image_ok(jpeg: &[u8]) -> bool {
    jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9])
}

#[test]
fn every_stop_path_finalises_the_file() {
    let Some((ff, codec)) = tools() else {
        eprintln!("skipped: ffmpeg/ffprobe with libx264 or libvpx-vp9 not found");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let long = Settings {
        fps: 10,
        max_duration: Duration::from_secs(60),
        ..Settings::default()
    };

    // action: stop (and the stop latch / lock / shutdown use the same path).
    let out = new_file(dir.path(), "stop", codec);
    let rec = recorder::start(
        Box::new(FakeSource::moving(320, 240)),
        sink(ff.clone(), codec, 10, out.clone()),
        long,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(600));
    rec.stop(EndReason::Locked);
    let o = rec.wait();
    assert_eq!(o.ended_by, EndReason::Locked);
    assert_eq!(probe(&out).3, o.frames);

    // The window closes.
    let out = new_file(dir.path(), "closed", codec);
    let src = FakeSource {
        close_after: Some(5),
        ..FakeSource::moving(320, 240)
    };
    let o = recorder::start(
        Box::new(src),
        sink(ff.clone(), codec, 10, out.clone()),
        long,
    )
    .unwrap()
    .wait();
    assert_eq!(o.ended_by, EndReason::WindowClosed);
    assert_eq!(probe(&out).3, o.frames);

    // The handle is dropped (daemon shutdown): finalised before drop returns.
    let out = new_file(dir.path(), "dropped", codec);
    let rec = recorder::start(
        Box::new(FakeSource::moving(320, 240)),
        sink(ff, codec, 10, out.clone()),
        long,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(rec);
    let (_, w, h, frames) = probe(&out);
    assert_eq!((w, h), (320, 240));
    assert!(frames >= 2, "{frames}");
}
