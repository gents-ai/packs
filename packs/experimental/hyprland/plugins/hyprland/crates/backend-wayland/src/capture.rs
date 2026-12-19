//! Per-window and per-output capture over `ext-image-copy-capture-v1`.
//!
//! # Threading model
//!
//! A [`Capturer`] owns one Wayland connection driven by a **dedicated event
//! thread**. The thread blocks in `poll(2)` on the Wayland socket and on a
//! waker socket, so it keeps reading events continuously:
//!
//! - the `ext_foreign_toplevel_list_v1` toplevel list and the `wl_output`
//!   list stay current without any request (a long-lived client that stops
//!   reading would eventually be disconnected by the compositor when title
//!   updates pile up);
//! - several captures can be in flight at once, each a small state machine
//!   keyed by an id stored as Wayland user data.
//!
//! The public API is **blocking** and `Send + Sync` (`Capturer` is a cheap
//! `Clone`). From tokio, call it inside `tokio::task::spawn_blocking`: after
//! the frame is ready, the calling thread reads the memfd, downscales and
//! JPEG-encodes, which is CPU-bound work that belongs on the blocking pool
//! anyway. That keeps this crate free of any async runtime.
//!
//! The thread exits when the last `Capturer` clone is dropped, or when the
//! connection breaks; later calls then fail with [`CaptureError::Disconnected`]
//! and the owner should reconnect.
//!
//! # Streams (recording)
//!
//! [`Capturer::stream`] keeps **one** capture session open and reuses one
//! memfd buffer: every [`CaptureStream::next_frame`] asks for one frame and
//! waits for it until a deadline. After the first frame the compositor only
//! answers once the source has new content (damage), so `Ok(None)` at the
//! deadline means "nothing changed" and the caller repeats its last frame.
//! The buffer is only reused after the caller has read the previous frame
//! (the next request is sent from `next_frame`), and it is reallocated when
//! the compositor changes the constraints (the window was resized). A closed
//! window ends the stream with [`CaptureError::Stopped`].

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use std::io::{Read, Write};
use std::os::fd::AsFd;

use thiserror::Error;
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1 as th, ext_foreign_toplevel_list_v1 as tl,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1 as top_src_mgr,
    ext_image_capture_source_v1 as src, ext_output_image_capture_source_manager_v1 as out_src_mgr,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as frame, ext_image_copy_capture_manager_v1 as ccm,
    ext_image_copy_capture_session_v1 as sess,
};

use crate::discovery::{self, DiscoveryError};
use crate::encode::{
    self, CaptureOpts, CapturedImage, EncodeError, PixelFormat, RawImage, Transform,
};
use crate::shm::ShmFile;

/// Default per-capture timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// A toplevel from `ext_foreign_toplevel_list_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToplevelInfo {
    /// Stable identifier; on Hyprland this equals the client's `stableId` (hex, no `0x`).
    pub identifier: String,
    /// `app_id` (Hyprland `class`).
    pub app_id: String,
    /// Title.
    pub title: String,
}

/// A `wl_output`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutputInfo {
    /// Connector name, e.g. `eDP-1`.
    pub name: String,
    /// Human-readable description.
    pub description: String,
}

/// What to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureTarget {
    /// A toplevel by its foreign-toplevel identifier.
    Toplevel(String),
    /// An output by connector name.
    Output(String),
}

/// Capture failure.
#[derive(Debug, Error)]
pub enum CaptureError {
    /// No compositor socket.
    #[error(transparent)]
    Discovery(#[from] DiscoveryError),
    /// A required global is not advertised.
    #[error("the compositor does not offer {0}")]
    MissingGlobal(&'static str),
    /// No toplevel with this identifier.
    #[error("no toplevel with identifier {0:?}")]
    UnknownToplevel(String),
    /// No output with this name.
    #[error("no output named {0:?}")]
    UnknownOutput(String),
    /// None of the offered shm formats is supported.
    #[error("no supported shm format (offered: {0:?})")]
    UnsupportedFormat(Vec<u32>),
    /// The buffer size advertised by the compositor is unusable.
    #[error("unusable buffer size {0}x{1}")]
    BadSize(u32, u32),
    /// A capture stream failed.
    #[error("capture stream failed: {0}")]
    Stream(String),
    /// The session stopped: the window closed or capture was revoked.
    #[error("capture session stopped (window closed or capture not allowed)")]
    Stopped,
    /// The frame failed.
    #[error("capture failed: {0}")]
    Failed(&'static str),
    /// No frame within the timeout.
    #[error("capture timed out after {0:?}")]
    Timeout(Duration),
    /// The Wayland connection or its thread is gone.
    #[error("wayland connection lost: {0}")]
    Disconnected(String),
    /// Local I/O (memfd).
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// Downscale or JPEG encoding failed.
    #[error(transparent)]
    Encode(#[from] EncodeError),
}

// ------------------------------------------------------------------ public handle

/// A long-lived capture connection (see the module docs for the threading model).
#[derive(Clone)]
pub struct Capturer {
    inner: Arc<Inner>,
    timeout: Duration,
}

impl std::fmt::Debug for Capturer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capturer")
            .field("socket", &self.inner.socket)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

struct Inner {
    tx: Mutex<mpsc::Sender<Cmd>>,
    waker: UnixStream,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
    socket: PathBuf,
}

impl Inner {
    fn send(&self, cmd: Cmd) -> Result<(), CaptureError> {
        if !self.shared.alive.load(Ordering::Acquire) {
            return Err(CaptureError::Disconnected(self.shared.last_error()));
        }
        self.tx
            .lock()
            .map_err(|_| CaptureError::Disconnected("poisoned".into()))?
            .send(cmd)
            .map_err(|_| CaptureError::Disconnected(self.shared.last_error()))?;
        // A full waker buffer already guarantees a wake-up.
        let _ = (&self.waker).write(&[1]);
        Ok(())
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Cmd::Shutdown);
        }
        let _ = (&self.waker).write(&[1]);
        if let Some(t) = self.thread.lock().ok().and_then(|mut t| t.take()) {
            let _ = t.join();
        }
    }
}

#[derive(Default)]
struct Shared {
    toplevels: RwLock<Vec<ToplevelInfo>>,
    outputs: RwLock<Vec<OutputInfo>>,
    alive: AtomicBool,
    error: Mutex<String>,
}

impl Shared {
    fn last_error(&self) -> String {
        self.error.lock().map(|e| e.clone()).unwrap_or_default()
    }
}

enum Cmd {
    Capture {
        target: CaptureTarget,
        timeout: Duration,
        reply: mpsc::Sender<Result<RawFrame, CaptureError>>,
    },
    StreamStart {
        target: CaptureTarget,
        paint_cursors: bool,
        events: mpsc::Sender<StreamMsg>,
        reply: mpsc::Sender<Result<u64, CaptureError>>,
    },
    StreamNext {
        id: u64,
    },
    StreamEnd {
        id: u64,
    },
    Shutdown,
}

/// Event thread → [`CaptureStream`].
enum StreamMsg {
    Frame {
        shm: Arc<ShmFile>,
        width: u32,
        height: u32,
        format: PixelFormat,
        transform: Transform,
        elapsed: Duration,
    },
    Stopped,
    Failed(String),
}

/// One frame of a [`CaptureStream`].
#[derive(Debug, Clone)]
pub struct StreamFrame {
    /// Full-resolution pixels.
    pub image: RawImage,
    /// Frame request → `ready` (includes waiting for the source to change).
    pub capture: Duration,
    /// Reading the pixels out of the memfd.
    pub read: Duration,
}

/// A long-lived capture session of one toplevel or output (see the module
/// docs). Dropping it ends the session.
pub struct CaptureStream {
    inner: Arc<Inner>,
    id: u64,
    rx: mpsc::Receiver<StreamMsg>,
    requested: bool,
    ended: bool,
}

impl std::fmt::Debug for CaptureStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureStream")
            .field("id", &self.id)
            .field("requested", &self.requested)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl CaptureStream {
    /// Requests the next frame (unless one is already requested) and waits
    /// for it until `until`. `Ok(None)`: the source did not change in time
    /// (the request stays pending). `Err(Stopped)`: the window closed or
    /// capture was revoked; the stream is over.
    pub fn next_frame(&mut self, until: Instant) -> Result<Option<StreamFrame>, CaptureError> {
        if self.ended {
            return Err(CaptureError::Stopped);
        }
        if !self.requested {
            self.inner.send(Cmd::StreamNext { id: self.id })?;
            self.requested = true;
        }
        let wait = until.saturating_duration_since(Instant::now());
        match self.rx.recv_timeout(wait) {
            Ok(StreamMsg::Frame {
                shm,
                width,
                height,
                format,
                transform,
                elapsed,
            }) => {
                self.requested = false;
                let t = Instant::now();
                let data = shm.read_all()?;
                Ok(Some(StreamFrame {
                    image: RawImage {
                        width,
                        height,
                        stride: width * 4,
                        format,
                        transform,
                        data,
                    },
                    capture: elapsed,
                    read: t.elapsed(),
                }))
            }
            Ok(StreamMsg::Stopped) => {
                self.ended = true;
                Err(CaptureError::Stopped)
            }
            Ok(StreamMsg::Failed(m)) => {
                self.ended = true;
                Err(CaptureError::Stream(m))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.ended = true;
                Err(CaptureError::Disconnected(self.inner.shared.last_error()))
            }
        }
    }
}

impl Drop for CaptureStream {
    fn drop(&mut self) {
        let _ = self.inner.send(Cmd::StreamEnd { id: self.id });
    }
}

struct RawFrame {
    shm: ShmFile,
    width: u32,
    height: u32,
    stride: u32,
    format: PixelFormat,
    transform: Transform,
    elapsed: Duration,
}

impl Capturer {
    /// Connects to the discovered session (see [`crate::discovery`]).
    pub fn connect() -> Result<Self, CaptureError> {
        let path = discovery::find_socket()?;
        Self::connect_to(&path)
    }

    /// Connects to an explicit socket path.
    pub fn connect_to(path: &Path) -> Result<Self, CaptureError> {
        let conn = discovery::connect_path(path)?;
        let (waker_rx, waker) = UnixStream::pair()?;
        waker.set_nonblocking(true)?;
        waker_rx.set_nonblocking(true)?;
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let (init_tx, init_rx) = mpsc::sync_channel(1);
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("gents-wayland".into())
            .spawn(move || event_thread(conn, rx, waker_rx, thread_shared, init_tx))?;
        match init_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(_) => {
                let _ = thread.join();
                return Err(CaptureError::Disconnected(shared.last_error()));
            }
        }
        Ok(Self {
            inner: Arc::new(Inner {
                tx: Mutex::new(tx),
                waker,
                shared,
                thread: Mutex::new(Some(thread)),
                socket: path.to_path_buf(),
            }),
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// Returns a handle using `timeout` per capture.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The socket this capturer is connected to.
    pub fn socket_path(&self) -> &Path {
        &self.inner.socket
    }

    /// Whether the connection is still up.
    pub fn is_alive(&self) -> bool {
        self.inner.shared.alive.load(Ordering::Acquire)
    }

    /// Current toplevels (kept up to date by the event thread).
    pub fn toplevels(&self) -> Vec<ToplevelInfo> {
        self.inner
            .shared
            .toplevels
            .read()
            .map(|t| t.clone())
            .unwrap_or_default()
    }

    /// One toplevel by identifier.
    pub fn toplevel(&self, identifier: &str) -> Option<ToplevelInfo> {
        self.inner
            .shared
            .toplevels
            .read()
            .ok()?
            .iter()
            .find(|t| t.identifier == identifier)
            .cloned()
    }

    /// Current outputs.
    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.inner
            .shared
            .outputs
            .read()
            .map(|o| o.clone())
            .unwrap_or_default()
    }

    /// Captures a toplevel (by foreign-toplevel identifier = Hyprland `stableId`).
    pub fn capture_toplevel(
        &self,
        identifier: &str,
        opts: CaptureOpts,
    ) -> Result<CapturedImage, CaptureError> {
        self.capture(CaptureTarget::Toplevel(identifier.to_owned()), opts)
    }

    /// Captures a whole output (pilot full-screen observe).
    pub fn capture_output(
        &self,
        name: &str,
        opts: CaptureOpts,
    ) -> Result<CapturedImage, CaptureError> {
        self.capture(CaptureTarget::Output(name.to_owned()), opts)
    }

    /// Captures and encodes `target`.
    pub fn capture(
        &self,
        target: CaptureTarget,
        opts: CaptureOpts,
    ) -> Result<CapturedImage, CaptureError> {
        let t0 = Instant::now();
        let (raw, capture, read) = self.capture_raw_timed(target)?;
        let mut img = encode::encode(&raw, &opts)?;
        img.timings.capture = capture;
        img.timings.read = read;
        img.timings.total = t0.elapsed();
        Ok(img)
    }

    /// Opens a capture stream of `target` (one session, one reused buffer;
    /// see the module docs). `paint_cursors` asks the compositor to draw the
    /// pointer into the frames.
    pub fn stream(
        &self,
        target: CaptureTarget,
        paint_cursors: bool,
    ) -> Result<CaptureStream, CaptureError> {
        let (events, rx) = mpsc::channel();
        let (reply, reply_rx) = mpsc::channel();
        self.inner.send(Cmd::StreamStart {
            target,
            paint_cursors,
            events,
            reply,
        })?;
        let id = match reply_rx.recv_timeout(self.timeout) {
            Ok(r) => r?,
            Err(_) => return Err(CaptureError::Disconnected(self.inner.shared.last_error())),
        };
        Ok(CaptureStream {
            inner: self.inner.clone(),
            id,
            rx,
            requested: false,
            ended: false,
        })
    }

    /// Captures `target` without encoding (full-resolution pixels).
    pub fn capture_raw(&self, target: CaptureTarget) -> Result<RawImage, CaptureError> {
        self.capture_raw_timed(target).map(|(raw, _, _)| raw)
    }

    fn capture_raw_timed(
        &self,
        target: CaptureTarget,
    ) -> Result<(RawImage, Duration, Duration), CaptureError> {
        let (reply, rx) = mpsc::channel();
        self.inner.send(Cmd::Capture {
            target,
            timeout: self.timeout,
            reply,
        })?;
        // The event thread enforces `timeout`; the slack only covers a wedged thread.
        let frame = match rx.recv_timeout(self.timeout + Duration::from_secs(2)) {
            Ok(r) => r?,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(CaptureError::Timeout(self.timeout));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(CaptureError::Disconnected(self.inner.shared.last_error()));
            }
        };
        let t_read = Instant::now();
        let data = frame.shm.read_all()?;
        let read = t_read.elapsed();
        Ok((
            RawImage {
                width: frame.width,
                height: frame.height,
                stride: frame.stride,
                format: frame.format,
                transform: frame.transform,
                data,
            },
            frame.elapsed,
            read,
        ))
    }
}

// ------------------------------------------------------------------ event thread

struct Top {
    handle: th::ExtForeignToplevelHandleV1,
    info: ToplevelInfo,
}

struct Out {
    global: u32,
    output: wl_output::WlOutput,
    info: OutputInfo,
}

struct Alloc {
    frame: frame::ExtImageCopyCaptureFrameV1,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    shm: ShmFile,
    width: u32,
    height: u32,
    format: PixelFormat,
}

/// The reusable buffer of a stream.
struct StreamBuf {
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    shm: Arc<ShmFile>,
    width: u32,
    height: u32,
    format: PixelFormat,
}

struct Stream {
    source: src::ExtImageCaptureSourceV1,
    session: sess::ExtImageCopyCaptureSessionV1,
    events: mpsc::Sender<StreamMsg>,
    size: Option<(u32, u32)>,
    formats: Vec<WEnum<wl_shm::Format>>,
    batch_done: bool,
    /// A full constraint batch arrived.
    constrained: bool,
    /// Constraints changed since the buffer was made.
    stale: bool,
    buf: Option<StreamBuf>,
    frame: Option<frame::ExtImageCopyCaptureFrameV1>,
    requested_at: Instant,
    /// The consumer asked for a frame that has not been delivered yet.
    wanted: bool,
    transform: Transform,
    retries: u8,
}

/// Allocates a memfd-backed `wl_buffer` for `size` in the best offered format.
fn alloc_buffer(
    shm: &wl_shm::WlShm,
    size: (u32, u32),
    formats: &[WEnum<wl_shm::Format>],
    qh: &QueueHandle<State>,
) -> Result<
    (
        wl_shm_pool::WlShmPool,
        wl_buffer::WlBuffer,
        ShmFile,
        PixelFormat,
    ),
    CaptureError,
> {
    const PREFERENCE: [(wl_shm::Format, PixelFormat); 4] = [
        (wl_shm::Format::Xrgb8888, PixelFormat::Xrgb8888),
        (wl_shm::Format::Argb8888, PixelFormat::Argb8888),
        (wl_shm::Format::Xbgr8888, PixelFormat::Xbgr8888),
        (wl_shm::Format::Abgr8888, PixelFormat::Abgr8888),
    ];
    let (w, h) = size;
    let Some((wl_fmt, fmt)) = PREFERENCE
        .into_iter()
        .find(|(f, _)| formats.contains(&WEnum::Value(*f)))
    else {
        let offered = formats.iter().map(|f| u32::from(*f)).collect();
        return Err(CaptureError::UnsupportedFormat(offered));
    };
    let stride = w.checked_mul(4);
    let len = stride
        .and_then(|s| s.checked_mul(h))
        .filter(|&l| l > 0 && i32::try_from(l).is_ok());
    let (Some(stride), Some(len)) = (stride, len) else {
        return Err(CaptureError::BadSize(w, h));
    };
    let shm_file = ShmFile::new(len as usize)?;
    // Casts are in range: `len` fits i32 (checked above) and w, h, stride ≤ len.
    let pool = shm.create_pool(shm_file.fd(), len as i32, qh, ());
    let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, wl_fmt, qh, ());
    Ok((pool, buffer, shm_file, fmt))
}

struct Pending {
    started: Instant,
    deadline: Instant,
    timeout: Duration,
    reply: mpsc::Sender<Result<RawFrame, CaptureError>>,
    source: src::ExtImageCaptureSourceV1,
    session: sess::ExtImageCopyCaptureSessionV1,
    size: Option<(u32, u32)>,
    formats: Vec<WEnum<wl_shm::Format>>,
    /// The last constraint batch ended with `done`; the next constraint event starts a new batch.
    batch_done: bool,
    /// Constraints changed while a frame was in flight.
    stale_constraints: bool,
    alloc: Option<Alloc>,
    transform: Transform,
    retries: u8,
}

#[derive(Default)]
struct State {
    shm: Option<wl_shm::WlShm>,
    list: Option<tl::ExtForeignToplevelListV1>,
    top_src: Option<top_src_mgr::ExtForeignToplevelImageCaptureSourceManagerV1>,
    out_src: Option<out_src_mgr::ExtOutputImageCaptureSourceManagerV1>,
    ccm: Option<ccm::ExtImageCopyCaptureManagerV1>,
    tops: Vec<Top>,
    outs: Vec<Out>,
    pending: HashMap<u64, Pending>,
    streams: HashMap<u64, Stream>,
    next_id: u64,
    shared: Arc<Shared>,
}

fn event_thread(
    conn: Connection,
    rx: mpsc::Receiver<Cmd>,
    mut waker: UnixStream,
    shared: Arc<Shared>,
    init: mpsc::SyncSender<Result<(), CaptureError>>,
) {
    let mut queue: EventQueue<State> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = State {
        shared: shared.clone(),
        ..State::default()
    };
    conn.display().get_registry(&qh, ());
    // 1st roundtrip: globals (and binds); 2nd: toplevel and output properties.
    let init_result = (|| {
        for _ in 0..2 {
            queue
                .roundtrip(&mut state)
                .map_err(|e| CaptureError::Disconnected(e.to_string()))?;
        }
        if state.shm.is_none() {
            return Err(CaptureError::MissingGlobal("wl_shm"));
        }
        if state.ccm.is_none() {
            return Err(CaptureError::MissingGlobal(
                "ext_image_copy_capture_manager_v1",
            ));
        }
        Ok(())
    })();
    state.publish_toplevels();
    state.publish_outputs();
    let ok = init_result.is_ok();
    shared.alive.store(ok, Ordering::Release);
    let _ = init.send(init_result);
    if !ok {
        return;
    }

    let err = run_loop(&conn, &mut queue, &qh, &mut state, &rx, &mut waker);
    if let Ok(mut e) = shared.error.lock() {
        *e = err.clone();
    }
    shared.alive.store(false, Ordering::Release);
    for (_, p) in state.pending.drain() {
        let _ = p.reply.send(Err(CaptureError::Disconnected(err.clone())));
    }
}

/// Returns the reason the loop ended.
fn run_loop(
    conn: &Connection,
    queue: &mut EventQueue<State>,
    qh: &QueueHandle<State>,
    state: &mut State,
    rx: &mpsc::Receiver<Cmd>,
    waker: &mut UnixStream,
) -> String {
    loop {
        if let Err(e) = queue.dispatch_pending(state) {
            return format!("dispatch: {e}");
        }
        loop {
            match rx.try_recv() {
                Ok(Cmd::Capture {
                    target,
                    timeout,
                    reply,
                }) => state.start(target, timeout, reply, qh),
                Ok(Cmd::StreamStart {
                    target,
                    paint_cursors,
                    events,
                    reply,
                }) => state.stream_start(target, paint_cursors, events, reply, qh),
                Ok(Cmd::StreamNext { id }) => {
                    if let Some(st) = state.streams.get_mut(&id) {
                        st.wanted = true;
                    }
                    state.stream_capture(id, qh);
                }
                Ok(Cmd::StreamEnd { id }) => state.stream_end(id),
                Ok(Cmd::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => {
                    return "capturer dropped".into();
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        state.expire(Instant::now());
        match conn.flush() {
            Ok(()) => {}
            Err(wayland_client::backend::WaylandError::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return format!("flush: {e}"),
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let timeout = state
            .next_deadline()
            .map(|d| d.saturating_duration_since(Instant::now()))
            .and_then(|d| rustix::event::Timespec::try_from(d).ok());
        let (wl_ready, wake_ready) = {
            let (wl_fd, wake_fd) = (guard.connection_fd(), waker.as_fd());
            let mut fds = [
                rustix::event::PollFd::new(&wl_fd, rustix::event::PollFlags::IN),
                rustix::event::PollFd::new(&wake_fd, rustix::event::PollFlags::IN),
            ];
            match rustix::event::poll(&mut fds, timeout.as_ref()) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(e) => return format!("poll: {e}"),
            }
            (!fds[0].revents().is_empty(), !fds[1].revents().is_empty())
        };
        if wl_ready {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return format!("read: {e}"),
            }
        } else {
            drop(guard);
        }
        if wake_ready {
            let mut buf = [0u8; 64];
            while matches!(waker.read(&mut buf), Ok(n) if n > 0) {}
        }
    }
}

impl State {
    fn publish_toplevels(&self) {
        if let Ok(mut t) = self.shared.toplevels.write() {
            *t = self
                .tops
                .iter()
                .filter(|t| !t.info.identifier.is_empty())
                .map(|t| t.info.clone())
                .collect();
        }
    }

    fn publish_outputs(&self) {
        if let Ok(mut o) = self.shared.outputs.write() {
            *o = self
                .outs
                .iter()
                .filter(|o| !o.info.name.is_empty())
                .map(|o| o.info.clone())
                .collect();
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.deadline).min()
    }

    fn expire(&mut self, now: Instant) {
        let late: Vec<(u64, Duration)> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline <= now)
            .map(|(id, p)| (*id, p.timeout))
            .collect();
        for (id, timeout) in late {
            self.finish(id, Err(CaptureError::Timeout(timeout)));
        }
    }

    fn start(
        &mut self,
        target: CaptureTarget,
        timeout: Duration,
        reply: mpsc::Sender<Result<RawFrame, CaptureError>>,
        qh: &QueueHandle<State>,
    ) {
        let source = match self.make_source(&target, qh) {
            Ok(s) => s,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let Some(ccm) = &self.ccm else {
            let _ = reply.send(Err(CaptureError::MissingGlobal(
                "ext_image_copy_capture_manager_v1",
            )));
            return;
        };
        self.next_id += 1;
        let id = self.next_id;
        let session = ccm.create_session(&source, ccm::Options::empty(), qh, id);
        let now = Instant::now();
        self.pending.insert(
            id,
            Pending {
                started: now,
                deadline: now + timeout,
                timeout,
                reply,
                source,
                session,
                size: None,
                formats: Vec::new(),
                batch_done: false,
                stale_constraints: false,
                alloc: None,
                transform: Transform::Normal,
                retries: 0,
            },
        );
    }

    fn make_source(
        &self,
        target: &CaptureTarget,
        qh: &QueueHandle<State>,
    ) -> Result<src::ExtImageCaptureSourceV1, CaptureError> {
        match target {
            CaptureTarget::Toplevel(id) => {
                let mgr = self.top_src.as_ref().ok_or(CaptureError::MissingGlobal(
                    "ext_foreign_toplevel_image_capture_source_manager_v1",
                ))?;
                let top = self
                    .tops
                    .iter()
                    .find(|t| &t.info.identifier == id)
                    .ok_or_else(|| CaptureError::UnknownToplevel(id.clone()))?;
                Ok(mgr.create_source(&top.handle, qh, ()))
            }
            CaptureTarget::Output(name) => {
                // TODO(M4+): zwlr_screencopy_v1 fallback for compositors without
                // ext_output_image_capture_source_manager_v1 (Hyprland ≥0.50 has it).
                let mgr = self.out_src.as_ref().ok_or(CaptureError::MissingGlobal(
                    "ext_output_image_capture_source_manager_v1",
                ))?;
                let out = self
                    .outs
                    .iter()
                    .find(|o| &o.info.name == name)
                    .ok_or_else(|| CaptureError::UnknownOutput(name.clone()))?;
                Ok(mgr.create_source(&out.output, qh, ()))
            }
        }
    }

    /// Allocates a buffer for the latest constraints and requests a frame.
    fn start_frame(&mut self, id: u64, qh: &QueueHandle<State>) {
        let Some(shm) = self.shm.clone() else { return };
        let Some(p) = self.pending.get_mut(&id) else {
            return;
        };
        let Some((w, h)) = p.size else {
            self.finish(id, Err(CaptureError::Failed("no buffer size before done")));
            return;
        };
        let (pool, buffer, shm_file, fmt) = match alloc_buffer(&shm, (w, h), &p.formats, qh) {
            Ok(a) => a,
            Err(e) => {
                self.finish(id, Err(e));
                return;
            }
        };
        let fr = p.session.create_frame(qh, id);
        fr.attach_buffer(&buffer);
        fr.damage_buffer(0, 0, w as i32, h as i32);
        fr.capture();
        p.stale_constraints = false;
        p.alloc = Some(Alloc {
            frame: fr,
            pool,
            buffer,
            shm: shm_file,
            width: w,
            height: h,
            format: fmt,
        });
    }

    fn drop_alloc(p: &mut Pending) -> Option<Alloc> {
        let a = p.alloc.take()?;
        a.frame.destroy();
        a.buffer.destroy();
        a.pool.destroy();
        Some(a)
    }

    fn finish(&mut self, id: u64, result: Result<(), CaptureError>) {
        let Some(mut p) = self.pending.remove(&id) else {
            return;
        };
        let alloc = Self::drop_alloc(&mut p);
        p.session.destroy();
        p.source.destroy();
        let msg = match (result, alloc) {
            (Ok(()), Some(a)) => Ok(RawFrame {
                shm: a.shm,
                width: a.width,
                height: a.height,
                stride: a.width * 4,
                format: a.format,
                transform: p.transform,
                elapsed: p.started.elapsed(),
            }),
            (Ok(()), None) => Err(CaptureError::Failed("ready without a buffer")),
            (Err(e), _) => Err(e),
        };
        let _ = p.reply.send(msg);
    }
}

impl State {
    fn stream_start(
        &mut self,
        target: CaptureTarget,
        paint_cursors: bool,
        events: mpsc::Sender<StreamMsg>,
        reply: mpsc::Sender<Result<u64, CaptureError>>,
        qh: &QueueHandle<State>,
    ) {
        let source = match self.make_source(&target, qh) {
            Ok(s) => s,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let Some(ccm) = &self.ccm else {
            source.destroy();
            let _ = reply.send(Err(CaptureError::MissingGlobal(
                "ext_image_copy_capture_manager_v1",
            )));
            return;
        };
        self.next_id += 1;
        let id = self.next_id;
        let opts = if paint_cursors {
            ccm::Options::PaintCursors
        } else {
            ccm::Options::empty()
        };
        let session = ccm.create_session(&source, opts, qh, id);
        self.streams.insert(
            id,
            Stream {
                source,
                session,
                events,
                size: None,
                formats: Vec::new(),
                batch_done: false,
                constrained: false,
                stale: false,
                buf: None,
                frame: None,
                requested_at: Instant::now(),
                wanted: false,
                transform: Transform::Normal,
                retries: 0,
            },
        );
        let _ = reply.send(Ok(id));
    }

    /// Requests a frame when one is wanted, none is in flight and the
    /// constraints are known; (re)allocates the buffer first if needed.
    fn stream_capture(&mut self, id: u64, qh: &QueueHandle<State>) {
        let Some(shm) = self.shm.clone() else { return };
        let Some(st) = self.streams.get_mut(&id) else {
            return;
        };
        if !st.wanted || st.frame.is_some() || !st.constrained {
            return;
        }
        if st.stale || st.buf.is_none() {
            st.stale = false;
            if let Some(b) = st.buf.take() {
                b.buffer.destroy();
                b.pool.destroy();
            }
            let Some(size) = st.size else {
                self.stream_fail(id, "no buffer size before done".into());
                return;
            };
            match alloc_buffer(&shm, size, &st.formats, qh) {
                Ok((pool, buffer, file, format)) => {
                    st.buf = Some(StreamBuf {
                        pool,
                        buffer,
                        shm: Arc::new(file),
                        width: size.0,
                        height: size.1,
                        format,
                    });
                }
                Err(e) => {
                    self.stream_fail(id, e.to_string());
                    return;
                }
            }
        }
        let Some(b) = &st.buf else { return };
        let fr = st.session.create_frame(qh, id);
        fr.attach_buffer(&b.buffer);
        fr.damage_buffer(0, 0, b.width as i32, b.height as i32);
        fr.capture();
        st.frame = Some(fr);
        st.requested_at = Instant::now();
    }

    fn stream_end(&mut self, id: u64) {
        let Some(st) = self.streams.remove(&id) else {
            return;
        };
        if let Some(f) = st.frame {
            f.destroy();
        }
        if let Some(b) = st.buf {
            b.buffer.destroy();
            b.pool.destroy();
        }
        st.session.destroy();
        st.source.destroy();
    }

    fn stream_fail(&mut self, id: u64, msg: String) {
        if let Some(st) = self.streams.get(&id) {
            let _ = st.events.send(StreamMsg::Failed(msg));
        }
        self.stream_end(id);
    }

    fn stream_stopped(&mut self, id: u64) {
        if let Some(st) = self.streams.get(&id) {
            let _ = st.events.send(StreamMsg::Stopped);
        }
        self.stream_end(id);
    }

    fn stream_session_event(&mut self, id: u64, e: sess::Event, qh: &QueueHandle<State>) {
        let Some(st) = self.streams.get_mut(&id) else {
            return;
        };
        let new_batch = |st: &mut Stream| {
            if st.batch_done {
                st.batch_done = false;
                st.formats.clear();
            }
        };
        match e {
            sess::Event::BufferSize { width, height } => {
                new_batch(st);
                st.size = Some((width, height));
            }
            sess::Event::ShmFormat { format } => {
                new_batch(st);
                st.formats.push(format);
            }
            sess::Event::Done => {
                st.batch_done = true;
                st.constrained = true;
                st.stale = true;
                self.stream_capture(id, qh);
            }
            sess::Event::Stopped => self.stream_stopped(id),
            _ => {}
        }
    }

    fn stream_frame_event(&mut self, id: u64, e: frame::Event, qh: &QueueHandle<State>) {
        let Some(st) = self.streams.get_mut(&id) else {
            return;
        };
        match e {
            frame::Event::Transform { transform } => st.transform = transform_from(transform),
            frame::Event::Ready => {
                if let Some(f) = st.frame.take() {
                    f.destroy();
                }
                st.wanted = false;
                st.retries = 0;
                if let Some(b) = &st.buf {
                    let _ = st.events.send(StreamMsg::Frame {
                        shm: b.shm.clone(),
                        width: b.width,
                        height: b.height,
                        format: b.format,
                        transform: st.transform,
                        elapsed: st.requested_at.elapsed(),
                    });
                }
            }
            frame::Event::Failed { reason } => {
                if let Some(f) = st.frame.take() {
                    f.destroy();
                }
                match reason {
                    WEnum::Value(frame::FailureReason::BufferConstraints) if st.retries < 3 => {
                        st.retries += 1;
                        st.stale = true;
                        self.stream_capture(id, qh);
                    }
                    WEnum::Value(frame::FailureReason::Stopped) => self.stream_stopped(id),
                    WEnum::Value(frame::FailureReason::BufferConstraints) => {
                        self.stream_fail(id, "buffer constraints keep changing".into())
                    }
                    _ => self.stream_fail(id, "unknown compositor error".into()),
                }
            }
            _ => {}
        }
    }
}

fn transform_from(t: WEnum<wl_output::Transform>) -> Transform {
    use wl_output::Transform as T;
    match t {
        WEnum::Value(T::_90) => Transform::Rotate90,
        WEnum::Value(T::_180) => Transform::Rotate180,
        WEnum::Value(T::_270) => Transform::Rotate270,
        WEnum::Value(T::Flipped) => Transform::Flipped,
        WEnum::Value(T::Flipped90) => Transform::Flipped90,
        WEnum::Value(T::Flipped180) => Transform::Flipped180,
        WEnum::Value(T::Flipped270) => Transform::Flipped270,
        _ => Transform::Normal,
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        r: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match e {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_shm" => s.shm = Some(r.bind(name, 1, qh, ())),
                "wl_output" => {
                    let output = r.bind(name, version.min(4), qh, name);
                    s.outs.push(Out {
                        global: name,
                        output,
                        info: OutputInfo::default(),
                    });
                }
                "ext_foreign_toplevel_list_v1" => s.list = Some(r.bind(name, 1, qh, ())),
                "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                    s.top_src = Some(r.bind(name, 1, qh, ()))
                }
                "ext_output_image_capture_source_manager_v1" => {
                    s.out_src = Some(r.bind(name, 1, qh, ()))
                }
                "ext_image_copy_capture_manager_v1" => s.ccm = Some(r.bind(name, 1, qh, ())),
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(i) = s.outs.iter().position(|o| o.global == name) {
                    let o = s.outs.remove(i);
                    if o.output.version() >= 3 {
                        o.output.release();
                    }
                    s.publish_outputs();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(
        s: &mut Self,
        _: &wl_output::WlOutput,
        e: wl_output::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(o) = s.outs.iter_mut().find(|o| o.global == *global) else {
            return;
        };
        match e {
            wl_output::Event::Name { name } => o.info.name = name,
            wl_output::Event::Description { description } => o.info.description = description,
            wl_output::Event::Done => s.publish_outputs(),
            _ => {}
        }
    }
}

impl Dispatch<tl::ExtForeignToplevelListV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &tl::ExtForeignToplevelListV1,
        e: tl::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let tl::Event::Toplevel { toplevel } = e {
            s.tops.push(Top {
                handle: toplevel,
                info: ToplevelInfo::default(),
            });
        }
    }

    event_created_child!(State, tl::ExtForeignToplevelListV1, [
        tl::EVT_TOPLEVEL_OPCODE => (th::ExtForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<th::ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        s: &mut Self,
        h: &th::ExtForeignToplevelHandleV1,
        e: th::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(i) = s.tops.iter().position(|t| &t.handle == h) else {
            return;
        };
        let t = &mut s.tops[i];
        match e {
            th::Event::Identifier { identifier } => t.info.identifier = identifier,
            th::Event::AppId { app_id } => t.info.app_id = app_id,
            th::Event::Title { title } => t.info.title = title,
            th::Event::Done => s.publish_toplevels(),
            th::Event::Closed => {
                let t = s.tops.remove(i);
                t.handle.destroy();
                s.publish_toplevels();
            }
            _ => {}
        }
    }
}

impl Dispatch<sess::ExtImageCopyCaptureSessionV1, u64> for State {
    fn event(
        s: &mut Self,
        _: &sess::ExtImageCopyCaptureSessionV1,
        e: sess::Event,
        id: &u64,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let id = *id;
        let Some(p) = s.pending.get_mut(&id) else {
            s.stream_session_event(id, e, qh);
            return;
        };
        let new_batch = |p: &mut Pending| {
            if p.batch_done {
                p.batch_done = false;
                p.formats.clear();
            }
        };
        match e {
            sess::Event::BufferSize { width, height } => {
                new_batch(p);
                p.size = Some((width, height));
            }
            sess::Event::ShmFormat { format } => {
                new_batch(p);
                p.formats.push(format);
            }
            sess::Event::Done => {
                p.batch_done = true;
                if p.alloc.is_none() {
                    s.start_frame(id, qh);
                } else {
                    p.stale_constraints = true;
                }
            }
            sess::Event::Stopped => s.finish(id, Err(CaptureError::Stopped)),
            _ => {}
        }
    }
}

impl Dispatch<frame::ExtImageCopyCaptureFrameV1, u64> for State {
    fn event(
        s: &mut Self,
        _: &frame::ExtImageCopyCaptureFrameV1,
        e: frame::Event,
        id: &u64,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let id = *id;
        let Some(p) = s.pending.get_mut(&id) else {
            s.stream_frame_event(id, e, qh);
            return;
        };
        match e {
            frame::Event::Transform { transform } => p.transform = transform_from(transform),
            frame::Event::Ready => s.finish(id, Ok(())),
            frame::Event::Failed { reason } => match reason {
                WEnum::Value(frame::FailureReason::BufferConstraints) if p.retries < 2 => {
                    // Re-allocate for the new constraints and retry.
                    p.retries += 1;
                    State::drop_alloc(p);
                    if p.stale_constraints {
                        s.start_frame(id, qh);
                    }
                }
                WEnum::Value(frame::FailureReason::Stopped) => {
                    s.finish(id, Err(CaptureError::Stopped))
                }
                WEnum::Value(frame::FailureReason::BufferConstraints) => s.finish(
                    id,
                    Err(CaptureError::Failed("buffer constraints keep changing")),
                ),
                _ => s.finish(id, Err(CaptureError::Failed("unknown compositor error"))),
            },
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore top_src_mgr::ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(State: ignore out_src_mgr::ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ignore src::ExtImageCaptureSourceV1);
delegate_noop!(State: ignore ccm::ExtImageCopyCaptureManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capturer_is_shareable_across_threads() {
        fn is_send_sync<T: Send + Sync + Clone>() {}
        is_send_sync::<Capturer>();
    }

    #[test]
    fn transforms_map_from_wayland() {
        use wl_output::Transform as T;
        assert_eq!(transform_from(WEnum::Value(T::Normal)), Transform::Normal);
        assert_eq!(transform_from(WEnum::Value(T::_90)), Transform::Rotate90);
        assert_eq!(
            transform_from(WEnum::Value(T::Flipped270)),
            Transform::Flipped270
        );
        assert_eq!(transform_from(WEnum::Unknown(77)), Transform::Normal);
    }
}
