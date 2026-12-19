//! Screen recording for `gents-desktop`.
//!
//! [`start`] takes a [`FrameSource`] (a capture stream of one window or
//! output) and a [`FrameSink`] factory (normally [`ffmpeg::FfmpegSink`]) and
//! runs the pipeline on two dedicated threads, never on the async runtime:
//!
//! ```text
//!  capture thread                      bounded channel        writer thread
//!  slot k: wait for damage until due ─▶ [Arc<frame>; 3] ─────▶ ffmpeg stdin
//!          (none: repeat last frame)    full: drop + count     EOF + wait on end
//! ```
//!
//! - **Clock** ([`schedule`]): one slot every `1/fps`. Each slot first waits
//!   for a *new* frame until it is due (the compositor only answers when the
//!   window changed); without one the previous frame is written again, so a
//!   still window still yields `fps` frames. Slots missed while capture was
//!   slow and frames the encoder could not take (the channel is full) are
//!   dropped and counted: `frames + dropped == slots`.
//! - **Size** ([`canvas`]): fixed by the first frame (≤ 1920 wide, even);
//!   later frames are scaled or letterboxed to it.
//! - **Contact sheet** ([`sheet`]): up to 6 evenly spaced frames kept as
//!   small thumbnails while recording.
//! - **End**: a stop ([`Recording::stop`], dropping the [`Recording`]), the
//!   auto-stop after `max_duration`, the source ending (window closed) or the
//!   encoder failing. The capture thread then closes the channel, and the
//!   writer gives ffmpeg EOF and waits for it to finish the file, on every
//!   path.

pub mod canvas;
pub mod ffmpeg;
pub mod paths;
pub mod schedule;
pub mod sheet;

use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use backend_wayland::RawImage;
use thiserror::Error;

pub use canvas::Canvas;
pub use sheet::ContactSheet;

/// One captured frame.
#[derive(Debug, Clone)]
pub struct SourceFrame {
    /// Pixels.
    pub image: RawImage,
    /// Request → ready.
    pub capture: Duration,
}

/// Why a source cannot deliver more frames.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SourceError {
    /// The window closed (or the output went away).
    #[error("the source closed")]
    Closed,
    /// Capture failed.
    #[error("capture failed: {0}")]
    Failed(String),
}

/// Something that produces frames on request (a capture stream).
pub trait FrameSource: Send {
    /// Waits until `until` for a frame with new content; `Ok(None)` when
    /// nothing changed in time (the caller repeats its previous frame).
    fn next_frame(&mut self, until: Instant) -> Result<Option<SourceFrame>, SourceError>;
}

/// Where encoded frames go (ffmpeg's stdin).
pub trait FrameSink: Send {
    /// Writes one `bgr0` frame of the recording's size.
    fn write(&mut self, frame: &[u8]) -> std::io::Result<()>;
    /// Ends the stream and finalises the file.
    fn finish(self: Box<Self>) -> Result<(), String>;
}

/// Makes the sink once the video size (`width`, `height`) is known.
pub type SinkFactory = Box<dyn FnOnce(u32, u32) -> Result<Box<dyn FrameSink>, String> + Send>;

/// Why a recording ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndReason {
    /// `action: stop`.
    StopRequested,
    /// The stop latch: `op: stop`, the stop key, `gents-desktopd stop`.
    Stopped,
    /// The session locked.
    Locked,
    /// The recorded window closed.
    WindowClosed,
    /// `max_secs` passed.
    MaxDuration,
    /// The daemon is shutting down.
    Shutdown,
    /// A deny-listed window appeared on the recorded output.
    DeniedWindow,
    /// The pilot batch it audited finished.
    PilotFinished,
    /// Capture failed.
    CaptureFailed,
    /// ffmpeg failed or exited.
    EncoderFailed,
}

impl EndReason {
    /// Wire code (`RecordResult::ended_by`).
    pub const fn code(self) -> &'static str {
        match self {
            Self::StopRequested => "stop_requested",
            Self::Stopped => "stopped",
            Self::Locked => "locked",
            Self::WindowClosed => "window_closed",
            Self::MaxDuration => "max_secs",
            Self::Shutdown => "shutdown",
            Self::DeniedWindow => "denied_window",
            Self::PilotFinished => "pilot_finished",
            Self::CaptureFailed => "capture_failed",
            Self::EncoderFailed => "encoder_failed",
        }
    }
}

/// Recording parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Frames per second (1..=30 from the API).
    pub fps: u32,
    /// Auto-stop.
    pub max_duration: Duration,
    /// Maximum video width.
    pub max_width: u32,
    /// How long the first frame may take.
    pub first_frame_timeout: Duration,
    /// Frames buffered for the encoder before new ones are dropped.
    pub queue: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            fps: 10,
            max_duration: Duration::from_secs(60),
            max_width: canvas::MAX_WIDTH,
            first_frame_timeout: Duration::from_secs(5),
            queue: 3,
        }
    }
}

/// Why a recording could not start.
#[derive(Debug, Error)]
pub enum StartError {
    /// No first frame (closed, failed or timed out).
    #[error("no first frame: {0}")]
    NoFirstFrame(String),
    /// The encoder could not be started.
    #[error("cannot start the encoder: {0}")]
    Encoder(String),
    /// The first frame could not be converted.
    #[error("cannot convert the first frame: {0}")]
    Render(String),
}

/// Running sum of durations.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Agg {
    /// Samples.
    pub n: u64,
    sum: Duration,
    max: Duration,
}

impl Agg {
    fn add(&mut self, d: Duration) {
        self.n += 1;
        self.sum += d;
        self.max = self.max.max(d);
    }

    /// Average in milliseconds (0 without samples).
    pub fn avg_ms(&self) -> f64 {
        if self.n == 0 {
            0.0
        } else {
            self.sum.as_secs_f64() * 1000.0 / self.n as f64
        }
    }

    /// Maximum in milliseconds.
    pub fn max_ms(&self) -> f64 {
        self.max.as_secs_f64() * 1000.0
    }
}

/// Per-stage timings.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    /// Capture of frames with new content.
    pub capture: Agg,
    /// Conversion to the video size.
    pub render: Agg,
    /// Handing a frame to the sink (the encoder's pace).
    pub write: Agg,
}

/// What a finished recording produced.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Frames written.
    pub frames: u64,
    /// Slots dropped (capture or encoder behind).
    pub dropped: u64,
    /// Slots in total (`frames + dropped`).
    pub slots: u64,
    /// Frames with new content.
    pub fresh: u64,
    /// Wall-clock length.
    pub duration: Duration,
    /// Video width.
    pub width: u32,
    /// Video height.
    pub height: u32,
    /// Why it ended.
    pub ended_by: EndReason,
    /// Capture or encoder error, if any (the file may still be usable).
    pub error: Option<String>,
    /// The contact sheet.
    pub sheet: Option<ContactSheet>,
    /// Timings.
    pub stats: Stats,
}

/// Stops a recording from anywhere (cheap to clone).
#[derive(Debug, Clone)]
pub struct Stopper(mpsc::Sender<EndReason>);

impl Stopper {
    /// Asks the recording to end with `reason` (the first reason wins).
    pub fn stop(&self, reason: EndReason) {
        let _ = self.0.send(reason);
    }
}

/// A running recording. Dropping it stops it (`shutdown`) and waits until
/// the file is finalised.
#[derive(Debug)]
pub struct Recording {
    stopper: Stopper,
    thread: Option<JoinHandle<Outcome>>,
    width: u32,
    height: u32,
}

impl Recording {
    /// Video width.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Video height.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// A handle that can stop this recording.
    pub fn stopper(&self) -> Stopper {
        self.stopper.clone()
    }

    /// Asks the recording to end.
    pub fn stop(&self, reason: EndReason) {
        self.stopper.stop(reason);
    }

    /// Whether it has ended and the file is finalised.
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the end (blocking) and returns the outcome.
    pub fn wait(mut self) -> Outcome {
        join(self.thread.take(), self.width, self.height)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stopper.stop(EndReason::Shutdown);
            let _ = join(self.thread.take(), self.width, self.height);
        }
    }
}

fn join(thread: Option<JoinHandle<Outcome>>, width: u32, height: u32) -> Outcome {
    thread.and_then(|t| t.join().ok()).unwrap_or(Outcome {
        frames: 0,
        dropped: 0,
        slots: 0,
        fresh: 0,
        duration: Duration::ZERO,
        width,
        height,
        ended_by: EndReason::CaptureFailed,
        error: Some("the recording thread panicked".into()),
        sheet: None,
        stats: Stats::default(),
    })
}

/// Waits for the first frame, fixes the video size, starts the sink and the
/// two threads. Blocking (up to `first_frame_timeout`).
pub fn start(
    mut source: Box<dyn FrameSource>,
    sink: SinkFactory,
    settings: Settings,
) -> Result<Recording, StartError> {
    let first = match source.next_frame(Instant::now() + settings.first_frame_timeout) {
        Ok(Some(f)) => f,
        Ok(None) => {
            return Err(StartError::NoFirstFrame(format!(
                "nothing within {} s",
                settings.first_frame_timeout.as_secs_f32()
            )));
        }
        Err(e) => return Err(StartError::NoFirstFrame(e.to_string())),
    };
    let canvas = Canvas::for_first(&first.image, settings.max_width);
    let mut stats = Stats::default();
    stats.capture.add(first.capture);
    let t = Instant::now();
    let first_frame = canvas
        .render(first.image)
        .map_err(|e| StartError::Render(e.to_string()))?;
    stats.render.add(t.elapsed());
    let sink = sink(canvas.width, canvas.height).map_err(StartError::Encoder)?;

    let (tx, rx) = mpsc::sync_channel::<Arc<Vec<u8>>>(settings.queue.max(1));
    let writer = std::thread::Builder::new()
        .name("gents-rec-write".into())
        .spawn(move || write_loop(rx, sink))
        .map_err(|e| StartError::Encoder(format!("cannot start the writer thread: {e}")))?;
    let (stop_tx, stop_rx) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("gents-rec-capture".into())
        .spawn(move || {
            capture_loop(Loop {
                source,
                canvas,
                latest: Arc::new(first_frame),
                tx,
                writer,
                stop: stop_rx,
                settings,
                stats,
            })
        })
        .map_err(|e| StartError::Encoder(format!("cannot start the capture thread: {e}")))?;
    Ok(Recording {
        stopper: Stopper(stop_tx),
        thread: Some(thread),
        width: canvas.width,
        height: canvas.height,
    })
}

fn write_loop(
    rx: mpsc::Receiver<Arc<Vec<u8>>>,
    mut sink: Box<dyn FrameSink>,
) -> (Agg, Option<String>) {
    let mut agg = Agg::default();
    let mut error = None;
    for frame in &rx {
        let t = Instant::now();
        if let Err(e) = sink.write(&frame) {
            error = Some(format!("writing to the encoder: {e}"));
            break;
        }
        agg.add(t.elapsed());
    }
    // Further sends fail, which tells the capture loop the encoder is gone.
    drop(rx);
    if let Err(e) = sink.finish() {
        error.get_or_insert(e);
    }
    (agg, error)
}

struct Loop {
    source: Box<dyn FrameSource>,
    canvas: Canvas,
    latest: Arc<Vec<u8>>,
    tx: mpsc::SyncSender<Arc<Vec<u8>>>,
    writer: JoinHandle<(Agg, Option<String>)>,
    stop: mpsc::Receiver<EndReason>,
    settings: Settings,
    stats: Stats,
}

fn capture_loop(mut l: Loop) -> Outcome {
    let start = Instant::now();
    let ticker = schedule::Ticker::new(start, l.settings.fps);
    let slots_max = ticker.slots_in(l.settings.max_duration).max(1);
    let mut sampler = sheet::Sampler::new(l.canvas.width, l.canvas.height, sheet::SHEET_MAX_WIDTH);
    let (mut frames, mut dropped, mut fresh) = (0u64, 0u64, 1u64);
    let mut error = None;
    let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);

    let mut emit = |k: u64, latest: &Arc<Vec<u8>>, frames: &mut u64, dropped: &mut u64| match l
        .tx
        .try_send(Arc::clone(latest))
    {
        Ok(()) => {
            sampler.offer(*frames, ms(ticker.offset(k)), latest);
            *frames += 1;
            true
        }
        Err(TrySendError::Full(_)) => {
            *dropped += 1;
            true
        }
        Err(TrySendError::Disconnected(_)) => false,
    };

    let mut k = 0u64;
    let ended_by = 'run: {
        if !emit(0, &l.latest, &mut frames, &mut dropped) {
            break 'run EndReason::EncoderFailed;
        }
        loop {
            let (next, skipped) = ticker.next_after(k, Instant::now());
            if next >= slots_max {
                dropped += skipped.min(slots_max.saturating_sub(k + 1));
                break 'run EndReason::MaxDuration;
            }
            dropped += skipped;
            k = next;
            let due = ticker.at(k);
            match l.source.next_frame(due) {
                Ok(Some(f)) => {
                    l.stats.capture.add(f.capture);
                    let t = Instant::now();
                    match l.canvas.render(f.image) {
                        Ok(v) => {
                            l.latest = Arc::new(v);
                            fresh += 1;
                        }
                        Err(e) => {
                            error = Some(format!("converting a frame: {e}"));
                            break 'run EndReason::CaptureFailed;
                        }
                    }
                    l.stats.render.add(t.elapsed());
                }
                Ok(None) => {}
                Err(SourceError::Closed) => break 'run EndReason::WindowClosed,
                Err(SourceError::Failed(m)) => {
                    error = Some(m);
                    break 'run EndReason::CaptureFailed;
                }
            }
            match l
                .stop
                .recv_timeout(due.saturating_duration_since(Instant::now()))
            {
                Ok(r) => break 'run r,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break 'run EndReason::Shutdown,
            }
            if !emit(k, &l.latest, &mut frames, &mut dropped) {
                break 'run EndReason::EncoderFailed;
            }
        }
    };
    let duration = start.elapsed();
    // Close the channel: the writer drains it, gives ffmpeg EOF and waits.
    drop(l.tx);
    drop(l.source);
    let (write, werr) = l
        .writer
        .join()
        .unwrap_or_else(|_| (Agg::default(), Some("the writer thread panicked".into())));
    l.stats.write = write;
    if let Some(e) = werr {
        error.get_or_insert(e);
    }
    let slots = frames + dropped;
    Outcome {
        frames,
        dropped,
        slots,
        fresh,
        duration,
        width: l.canvas.width,
        height: l.canvas.height,
        ended_by,
        error,
        sheet: sampler.finish(),
        stats: l.stats,
    }
}

/// Test doubles shared by the unit and integration tests.
pub mod testing {
    use super::*;
    use backend_wayland::{PixelFormat, Transform};
    use std::sync::Mutex;

    /// A `w`×`h` `bgr0` frame with a moving bar at `step` (so frames differ).
    pub fn pattern(w: u32, h: u32, step: u64) -> RawImage {
        let mut data = vec![0u8; (w * h * 4) as usize];
        let bar = (step * 7 % u64::from(w.max(1))) as u32;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let on = x.abs_diff(bar) < 4;
                let px = if on {
                    [255, 255, 255, 0]
                } else {
                    [(x % 256) as u8, (y % 256) as u8, 128, 0]
                };
                data[i..i + 4].copy_from_slice(&px);
            }
        }
        RawImage {
            width: w,
            height: h,
            stride: w * 4,
            format: PixelFormat::Xrgb8888,
            transform: Transform::Normal,
            data,
        }
    }

    /// A fake window: new content every `change_every` requests (0: only
    /// the first frame, a still window), closing after `close_after`.
    pub struct FakeSource {
        /// Size.
        pub size: (u32, u32),
        /// New content every N requests (0: never after the first).
        pub change_every: u64,
        /// Close (window closed) after this many requests.
        pub close_after: Option<u64>,
        /// Capture latency.
        pub latency: Duration,
        /// Requests so far.
        pub calls: u64,
    }

    impl FakeSource {
        /// A source that changes on every request.
        pub fn moving(w: u32, h: u32) -> Self {
            Self {
                size: (w, h),
                change_every: 1,
                close_after: None,
                latency: Duration::ZERO,
                calls: 0,
            }
        }
    }

    impl FrameSource for FakeSource {
        fn next_frame(&mut self, until: Instant) -> Result<Option<SourceFrame>, SourceError> {
            self.calls += 1;
            if self.close_after.is_some_and(|n| self.calls > n) {
                return Err(SourceError::Closed);
            }
            let changes = self.calls == 1
                || (self.change_every > 0 && self.calls.is_multiple_of(self.change_every));
            if !changes {
                std::thread::sleep(until.saturating_duration_since(Instant::now()));
                return Ok(None);
            }
            std::thread::sleep(self.latency);
            Ok(Some(SourceFrame {
                image: pattern(self.size.0, self.size.1, self.calls),
                capture: self.latency,
            }))
        }
    }

    /// Counts frames; optionally slow; records `finish`.
    #[derive(Clone, Default)]
    pub struct CountingSink {
        /// Frames written and whether `finish` ran, shared with the test.
        pub log: Arc<Mutex<(u64, bool)>>,
        /// Time per write.
        pub delay: Duration,
    }

    impl FrameSink for CountingSink {
        fn write(&mut self, _frame: &[u8]) -> std::io::Result<()> {
            std::thread::sleep(self.delay);
            self.log.lock().unwrap_or_else(|e| e.into_inner()).0 += 1;
            Ok(())
        }
        fn finish(self: Box<Self>) -> Result<(), String> {
            self.log.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
            Ok(())
        }
    }

    /// A sink factory for `sink`.
    pub fn factory(sink: CountingSink) -> SinkFactory {
        Box::new(move |_, _| Ok(Box::new(sink) as Box<dyn FrameSink>))
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn settings(fps: u32, max_ms: u64) -> Settings {
        Settings {
            fps,
            max_duration: Duration::from_millis(max_ms),
            ..Settings::default()
        }
    }

    #[test]
    fn auto_stop_writes_one_frame_per_slot() {
        let sink = CountingSink::default();
        let rec = start(
            Box::new(FakeSource::moving(64, 48)),
            factory(sink.clone()),
            settings(20, 500),
        )
        .unwrap();
        assert_eq!((rec.width(), rec.height()), (64, 48));
        let o = rec.wait();
        assert_eq!(o.ended_by, EndReason::MaxDuration);
        assert_eq!(o.slots, 10, "{o:?}");
        assert_eq!(o.frames + o.dropped, o.slots);
        assert!(o.frames >= 9, "{o:?}");
        assert!(o.duration >= Duration::from_millis(400), "{:?}", o.duration);
        let (written, finished) = *sink.log.lock().unwrap();
        assert_eq!((written, finished), (o.frames, true), "finalised");
        let sheet = o.sheet.unwrap();
        assert!(sheet.frames_ms.len() <= 6 && sheet.frames_ms[0] == 0);
    }

    #[test]
    fn a_still_window_still_yields_frames_at_the_rate() {
        let sink = CountingSink::default();
        let src = FakeSource {
            change_every: 0,
            ..FakeSource::moving(32, 32)
        };
        let o = start(Box::new(src), factory(sink), settings(10, 600))
            .unwrap()
            .wait();
        assert_eq!(o.slots, 6);
        assert_eq!(o.fresh, 1, "only the first frame was new");
        assert!(o.frames >= 5, "{o:?}");
    }

    #[test]
    fn a_slow_encoder_drops_frames_and_counts_them() {
        let sink = CountingSink {
            delay: Duration::from_millis(60),
            ..CountingSink::default()
        };
        let o = start(
            Box::new(FakeSource::moving(32, 32)),
            factory(sink.clone()),
            Settings {
                queue: 1,
                ..settings(30, 1_000)
            },
        )
        .unwrap()
        .wait();
        assert!(o.dropped > 5, "{o:?}");
        assert_eq!(o.frames + o.dropped, o.slots);
        assert_eq!(o.slots, 30);
        assert_eq!(
            sink.log.lock().unwrap().0,
            o.frames,
            "every sent frame written"
        );
    }

    #[test]
    fn slow_capture_skips_slots_and_counts_them() {
        let src = FakeSource {
            latency: Duration::from_millis(120),
            ..FakeSource::moving(32, 32)
        };
        let o = start(
            Box::new(src),
            factory(CountingSink::default()),
            settings(20, 1_000),
        )
        .unwrap()
        .wait();
        assert!(o.dropped >= 5, "{o:?}");
        assert_eq!(o.frames + o.dropped, o.slots);
    }

    #[test]
    fn stop_window_close_and_drop_all_finalise() {
        // Stop.
        let sink = CountingSink::default();
        let rec = start(
            Box::new(FakeSource::moving(32, 32)),
            factory(sink.clone()),
            settings(10, 60_000),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(250));
        rec.stop(EndReason::StopRequested);
        let t = Instant::now();
        let o = rec.wait();
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "stops within a period"
        );
        assert_eq!(o.ended_by, EndReason::StopRequested);
        assert!(sink.log.lock().unwrap().1);
        // Window closed.
        let sink = CountingSink::default();
        let src = FakeSource {
            close_after: Some(4),
            ..FakeSource::moving(32, 32)
        };
        let o = start(Box::new(src), factory(sink.clone()), settings(10, 60_000))
            .unwrap()
            .wait();
        assert_eq!(o.ended_by, EndReason::WindowClosed);
        assert!(o.frames >= 3);
        assert!(sink.log.lock().unwrap().1);
        // Dropping the handle (daemon shutdown).
        let sink = CountingSink::default();
        let rec = start(
            Box::new(FakeSource::moving(32, 32)),
            factory(sink.clone()),
            settings(10, 60_000),
        )
        .unwrap();
        drop(rec);
        assert!(
            sink.log.lock().unwrap().1,
            "drop finalises before returning"
        );
    }

    #[test]
    fn start_errors_are_reported() {
        let src = FakeSource {
            close_after: Some(0),
            ..FakeSource::moving(8, 8)
        };
        let e = start(
            Box::new(src),
            factory(CountingSink::default()),
            settings(10, 100),
        )
        .unwrap_err();
        assert!(matches!(e, StartError::NoFirstFrame(_)), "{e}");
        let fail: SinkFactory = Box::new(|_, _| Err("no ffmpeg".into()));
        let e = start(Box::new(FakeSource::moving(8, 8)), fail, settings(10, 100)).unwrap_err();
        assert!(e.to_string().contains("no ffmpeg"));
    }

    #[test]
    fn end_reason_codes() {
        assert_eq!(EndReason::MaxDuration.code(), "max_secs");
        assert_eq!(EndReason::Stopped.code(), "stopped");
        assert_eq!(EndReason::WindowClosed.code(), "window_closed");
    }
}
