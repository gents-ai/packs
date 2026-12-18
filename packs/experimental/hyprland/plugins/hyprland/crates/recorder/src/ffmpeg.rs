//! The `ffmpeg` child process: encoder detection, argv building and the
//! frame sink that pipes raw frames into its stdin.
//!
//! ffmpeg is a separate program started with an argv (never through a
//! shell), so its licence does not reach this crate; no libav* is linked.
//! It runs in its own process group, so a Ctrl+C in the daemon's terminal
//! does not reach it: the daemon finalises the file itself by closing stdin
//! (EOF) and waiting for ffmpeg to write the trailer (the mp4 `moov` atom).

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::FrameSink;

/// How long ffmpeg may take to finish the file after EOF before it is killed.
pub const FINISH_TIMEOUT: Duration = Duration::from_secs(30);
/// How long `ffmpeg -encoders` / `-version` may take.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Bytes of ffmpeg's stderr kept for error messages.
const STDERR_TAIL: usize = 2000;

/// The video codec a recording uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    /// H.264 (`libx264`) in mp4 with `+faststart`.
    H264,
    /// VP9 (`libvpx-vp9`) in webm, when ffmpeg has no libx264.
    Vp9,
}

impl Codec {
    /// Short name, e.g. `h264`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Vp9 => "vp9",
        }
    }

    /// ffmpeg encoder name.
    pub const fn encoder(self) -> &'static str {
        match self {
            Self::H264 => "libx264",
            Self::Vp9 => "libvpx-vp9",
        }
    }

    /// File extension (no dot).
    pub const fn extension(self) -> &'static str {
        match self {
            Self::H264 => "mp4",
            Self::Vp9 => "webm",
        }
    }
}

/// The video encoder names in `ffmpeg -hide_banner -encoders` output.
///
/// Lines look like ` V....D libx264   libx264 H.264 / AVC ...`; the legend
/// at the top (` V..... = Video`) and the `------` separator are skipped.
pub fn parse_encoders(text: &str) -> Vec<String> {
    let mut past_legend = false;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("---") {
            past_legend = true;
            continue;
        }
        let mut it = line.split_whitespace();
        let (Some(flags), Some(name)) = (it.next(), it.next()) else {
            continue;
        };
        if !past_legend && name == "=" {
            continue;
        }
        if flags.len() == 6 && flags.starts_with('V') && name != "=" {
            out.push(name.to_owned());
        }
    }
    out
}

/// The codec to use: libx264 if present, else libvpx-vp9.
pub fn choose_codec<S: AsRef<str>>(encoders: &[S]) -> Option<Codec> {
    let has = |n: &str| encoders.iter().any(|e| e.as_ref() == n);
    if has(Codec::H264.encoder()) {
        Some(Codec::H264)
    } else if has(Codec::Vp9.encoder()) {
        Some(Codec::Vp9)
    } else {
        None
    }
}

/// The version from `ffmpeg -version`'s first line (`ffmpeg version n9.1 ...`).
pub fn parse_version(text: &str) -> Option<String> {
    let first = text.lines().next()?;
    let mut it = first.split_whitespace();
    (it.next()? == "ffmpeg" && it.next()? == "version").then_some(())?;
    it.next().map(str::to_owned)
}

/// Finds an executable `name` on `path` (a `PATH` value).
pub fn find_on_path(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path?)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// `ffmpeg` on `PATH`, else `/usr/bin/ffmpeg` (systemd user units may have a
/// short `PATH`).
pub fn find_ffmpeg(path: Option<&OsStr>) -> Option<PathBuf> {
    find_on_path("ffmpeg", path).or_else(|| {
        let p = PathBuf::from("/usr/bin/ffmpeg");
        p.is_file().then_some(p)
    })
}

/// What `ffmpeg` can do here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// The executable.
    pub path: PathBuf,
    /// `ffmpeg -version`, e.g. `n9.1`.
    pub version: Option<String>,
    /// The codec recordings will use; `None`: neither libx264 nor libvpx-vp9.
    pub codec: Option<Codec>,
}

/// Runs `ffmpeg -version` and `ffmpeg -encoders` once.
pub fn probe(ffmpeg: &Path) -> Result<Probe, String> {
    let version = run_capture(ffmpeg, &["-hide_banner", "-version"], PROBE_TIMEOUT)
        .ok()
        .and_then(|t| parse_version(&t));
    let encoders = run_capture(ffmpeg, &["-hide_banner", "-encoders"], PROBE_TIMEOUT)?;
    Ok(Probe {
        path: ffmpeg.to_path_buf(),
        version,
        codec: choose_codec(&parse_encoders(&encoders)),
    })
}

/// Runs `program args` (no shell) and returns its stdout, within `timeout`.
fn run_capture(program: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", program.display()))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let end = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} did not answer in time", program.display()));
            }
        }
    }
    reader.join().map_err(|_| "reader panicked".to_owned())
}

/// ffmpeg arguments for raw `bgr0` frames of `width`×`height` at `fps` on
/// stdin, written to `out`. One element per argument; nothing is ever
/// interpreted by a shell. `-y` lets ffmpeg write into the 0600 file the
/// caller created beforehand (its mode is kept).
pub fn argv(codec: Codec, width: u32, height: u32, fps: u32, out: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = [
        "-hide_banner",
        "-nostats",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "bgr0",
        "-s",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    a.push(format!("{width}x{height}").into());
    a.push("-r".into());
    a.push(fps.to_string().into());
    for s in ["-i", "-", "-an", "-c:v", codec.encoder()] {
        a.push(s.into());
    }
    let tail: &[&str] = match codec {
        Codec::H264 => &[
            "-preset",
            "veryfast",
            "-crf",
            "26",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ],
        Codec::Vp9 => &[
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-row-mt",
            "1",
            "-b:v",
            "0",
            "-crf",
            "36",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "webm",
        ],
    };
    a.extend(tail.iter().map(OsString::from));
    a.push("-y".into());
    a.push(out.as_os_str().to_owned());
    a
}

/// A running ffmpeg reading raw frames on stdin.
pub struct FfmpegSink {
    child: Child,
    stdin: Option<ChildStdin>,
    stderr: Option<JoinHandle<String>>,
    finish_timeout: Duration,
    reaped: bool,
}

impl std::fmt::Debug for FfmpegSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegSink")
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

impl FfmpegSink {
    /// Starts `ffmpeg` with `argv` (see [`argv`]) in its own process group.
    pub fn spawn(ffmpeg: &Path, argv: &[OsString]) -> std::io::Result<Self> {
        let mut child = Command::new(ffmpeg)
            .args(argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        let stdin = child.stdin.take();
        let stderr = child.stderr.take().map(|mut e| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while let Ok(n) = e.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > STDERR_TAIL * 2 {
                        buf.drain(..buf.len() - STDERR_TAIL);
                    }
                }
                let start = buf.len().saturating_sub(STDERR_TAIL);
                String::from_utf8_lossy(&buf[start..]).trim().to_owned()
            })
        });
        Ok(Self {
            child,
            stdin,
            stderr,
            finish_timeout: FINISH_TIMEOUT,
            reaped: false,
        })
    }

    fn stderr_tail(&mut self) -> String {
        self.stderr
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default()
    }
}

impl FrameSink for FfmpegSink {
    fn write(&mut self, frame: &[u8]) -> std::io::Result<()> {
        match self.stdin.as_mut() {
            Some(s) => s.write_all(frame),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }

    /// EOF, then waits for ffmpeg to finish the file (kills it after
    /// [`FINISH_TIMEOUT`]).
    fn finish(mut self: Box<Self>) -> Result<(), String> {
        drop(self.stdin.take());
        let end = Instant::now() + self.finish_timeout;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
                Ok(None) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    self.reaped = true;
                    return Err(format!(
                        "ffmpeg did not finish the file within {} s and was killed",
                        self.finish_timeout.as_secs()
                    ));
                }
                Err(e) => return Err(format!("waiting for ffmpeg: {e}")),
            }
        };
        self.reaped = true;
        let tail = self.stderr_tail();
        if status.success() {
            Ok(())
        } else {
            Err(format!("ffmpeg exited with {status}: {tail}"))
        }
    }
}

impl Drop for FfmpegSink {
    fn drop(&mut self) {
        if !self.reaped {
            drop(self.stdin.take());
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENCODERS: &str = "Encoders:
 V..... = Video
 A..... = Audio
 S..... = Subtitle
 .F.... = Frame-level multithreading
 ------
 V....D a64multi             Multicolor charset for Commodore 64 (codec a64_multi)
 V....D libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 (codec h264)
 V....D libx264rgb           libx264 H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 RGB (codec h264)
 V..... h264_v4l2m2m         V4L2 mem2mem H.264 encoder wrapper (codec h264)
 V....D libvpx-vp9           libvpx VP9 (codec vp9)
 A....D aac                  AAC (Advanced Audio Coding)
";

    #[test]
    fn encoder_detection_parses_ffmpeg_output() {
        let e = parse_encoders(ENCODERS);
        assert!(e.contains(&"libx264".to_owned()));
        assert!(e.contains(&"libvpx-vp9".to_owned()));
        assert!(e.contains(&"h264_v4l2m2m".to_owned()));
        assert!(!e.contains(&"aac".to_owned()), "audio is not video");
        assert!(
            !e.iter().any(|n| n == "=" || n.is_empty()),
            "legend skipped"
        );
        assert_eq!(choose_codec(&e), Some(Codec::H264));
        let no_x264: Vec<_> = e.iter().filter(|n| *n != "libx264").collect();
        assert_eq!(choose_codec(&no_x264), Some(Codec::Vp9));
        assert_eq!(choose_codec(&["h264_v4l2m2m", "mpeg4"]), None);
        assert_eq!(choose_codec::<&str>(&[]), None);
        assert!(parse_encoders("garbage\n\n").is_empty());
        assert_eq!(
            parse_version("ffmpeg version n9.1 Copyright (c) 2000-2026\nbuilt with gcc"),
            Some("n9.1".to_owned())
        );
        assert_eq!(parse_version("avconv 1"), None);
    }

    #[test]
    fn argv_is_one_element_per_argument_and_never_a_shell() {
        let out = Path::new("/tmp/a dir/x'; rm -rf ~ #.mp4");
        let a = argv(Codec::H264, 1400, 960, 10, out);
        let s: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert_eq!(
            s,
            [
                "-hide_banner",
                "-nostats",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "bgr0",
                "-s",
                "1400x960",
                "-r",
                "10",
                "-i",
                "-",
                "-an",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "26",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
                "-y",
                "/tmp/a dir/x'; rm -rf ~ #.mp4",
            ]
        );
        assert!(!s.iter().any(|x| x == "sh" || x == "-c"));
        let v = argv(Codec::Vp9, 640, 480, 30, Path::new("o.webm"));
        let v: Vec<String> = v.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(v.windows(2).any(|w| w == ["-c:v", "libvpx-vp9"]));
        assert!(v.windows(2).any(|w| w == ["-f", "webm"]));
        assert!(v.windows(2).any(|w| w == ["-r", "30"]));
        assert_eq!(v.last().map(String::as_str), Some("o.webm"));
        assert_eq!(
            (Codec::Vp9.extension(), Codec::H264.extension()),
            ("webm", "mp4")
        );
    }

    #[test]
    fn find_on_path_needs_an_executable_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ffmpeg");
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        let path = std::env::join_paths([d.path()]).unwrap();
        assert_eq!(find_on_path("ffmpeg", Some(&path)), None, "not executable");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_on_path("ffmpeg", Some(&path)), Some(p));
        assert_eq!(find_on_path("ffmpeg", None), None);
        let rel = std::env::join_paths(["relative/dir"]).unwrap();
        assert_eq!(
            find_on_path("ffmpeg", Some(&rel)),
            None,
            "relative PATH entries are skipped"
        );
    }
}
