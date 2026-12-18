//! Virtual pointer and keyboard for pilot mode (design §0.2 "borrow focus", §3).
//!
//! # Connection and threading
//!
//! A [`SeatInput`] owns **its own** Wayland connection, driven by a dedicated
//! thread, the same pattern as [`crate::Capturer`]: a blocking, `Send + Sync`
//! API (call it from `tokio::task::spawn_blocking`) in front of a thread that
//! owns every protocol object. The daemon opens one `SeatInput` per pilot
//! lease and drops it at the end, so the virtual devices live exactly as long
//! as the lease and a fresh keymap is read for each lease. It does not share
//! the capturer's connection: a protocol error from input (or a compositor
//! that kills the client) must never take capture down, and vice versa.
//!
//! # What connecting does (read-only)
//!
//! [`SeatInput::connect`] binds `wl_seat`, `zwlr_virtual_pointer_manager_v1`,
//! `zwp_virtual_keyboard_manager_v1` and `ext_idle_notifier_v1`, calls
//! `wl_seat.get_keyboard` and reads the compositor's current
//! `wl_keyboard.keymap` (fd + size, read with `pread`; no `mmap`, no
//! `unsafe`), and parses it into a [`KeymapIndex`]. It creates **no** input
//! device and sends no input. Devices are created lazily:
//! [`SeatInput::pointer`] creates a virtual pointer, [`SeatInput::keyboard`]
//! creates a virtual keyboard and uploads the **same** keymap bytes, so the
//! operator's layout is preserved (no keymap swapping in v1).
//!
//! # Stuck-input safety
//!
//! The thread tracks every pressed key and button. A key stroke is press,
//! delay, release, with the modifier state set explicitly before the press
//! and cleared with the release. On `release_all`, on drop of a device
//! handle, on drop of the last handle, on any error of a stroke or button
//! and when the command channel closes, the thread releases every pressed
//! key and button and resets the modifiers before destroying the device.
//!
//! # Operator activity (takeover detection)
//!
//! When the compositor offers `ext_idle_notifier_v1` (v2:
//! `get_input_idle_notification`, which ignores idle inhibitors), the thread
//! keeps an input-idle notification with a tiny timeout (1 ms by default).
//! Every `resumed` event means "some input happened". Events are attributed
//! by ordering on this connection: our own injected events are always
//! followed by a `wl_display.sync` roundtrip, so a `resumed` read **outside**
//! such a roundtrip was caused by input that is not ours (the operator, or
//! another client). [`SeatInput::take_foreign_activity`] returns and resets
//! that counter. Not verified without injecting input: whether Hyprland
//! counts virtual input as activity at all (the attribution is correct either
//! way) and how promptly it honours a 1 ms timeout.

pub mod keymap;

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use thiserror::Error;
use wayland_client::protocol::{wl_keyboard, wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1 as idle_note, ext_idle_notifier_v1 as idle_mgr,
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1 as vk_mgr, zwp_virtual_keyboard_v1 as vk,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1 as vp_mgr, zwlr_virtual_pointer_v1 as vp,
};

pub use keymap::{ChordMods, KeyStroke, KeymapError, KeymapIndex, MAX_KEYMAP_BYTES};

use crate::discovery::{self, DiscoveryError};
use crate::shm::ShmFile;

/// Default delay after each key press and each key release, below the input
/// rate limits of apps that drop fast synthetic input.
pub const DEFAULT_KEY_DELAY: Duration = Duration::from_millis(8);
/// Default input-idle timeout (ms) for operator-activity detection.
pub const DEFAULT_IDLE_TIMEOUT_MS: u32 = 1;
/// Default timeout of one blocking call.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Value of one wheel notch in `axis` units (libinput reports 15° per click).
pub const WHEEL_STEP: f64 = 15.0;

/// evdev `BTN_LEFT`.
pub const BTN_LEFT: u32 = 0x110;
/// evdev `BTN_RIGHT`.
pub const BTN_RIGHT: u32 = 0x111;
/// evdev `BTN_MIDDLE`.
pub const BTN_MIDDLE: u32 = 0x112;

/// `wl_keyboard.keymap_format.xkb_v1`.
const KEYMAP_FORMAT_XKB_V1: u32 = 1;
/// `wl_keyboard.key_state`.
const KEY_RELEASED: u32 = 0;
const KEY_PRESSED: u32 = 1;

/// Tunables of a [`SeatInput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputOptions {
    /// Delay after each key press and each key release.
    pub key_delay: Duration,
    /// Input-idle timeout for activity detection; `None` disables it.
    pub idle_timeout_ms: Option<u32>,
    /// Timeout of one blocking call.
    pub call_timeout: Duration,
}

impl Default for InputOptions {
    fn default() -> Self {
        Self {
            key_delay: DEFAULT_KEY_DELAY,
            idle_timeout_ms: Some(DEFAULT_IDLE_TIMEOUT_MS),
            call_timeout: DEFAULT_CALL_TIMEOUT,
        }
    }
}

/// A pointer button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerButton {
    /// Primary.
    Left,
    /// Secondary.
    Right,
    /// Middle.
    Middle,
}

impl PointerButton {
    /// evdev code.
    pub const fn code(self) -> u32 {
        match self {
            Self::Left => BTN_LEFT,
            Self::Right => BTN_RIGHT,
            Self::Middle => BTN_MIDDLE,
        }
    }
}

/// The compositor layout box in logical pixels: the union of all outputs'
/// logical rectangles (what `motion_absolute` positions are relative to).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutBox {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width (> 0).
    pub w: u32,
    /// Height (> 0).
    pub h: u32,
}

impl LayoutBox {
    /// `(x, y, x_extent, y_extent)` for `motion_absolute`: the point is
    /// floored to a whole logical pixel (so a point inside a window stays
    /// inside it) and clamped into the box.
    pub fn absolute(&self, x: f64, y: f64) -> Option<(u32, u32, u32, u32)> {
        if self.w == 0 || self.h == 0 || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let axis = |v: f64, origin: i32, extent: u32| -> u32 {
            let rel = v.floor() - f64::from(origin);
            rel.clamp(0.0, f64::from(extent - 1)) as u32
        };
        Some((
            axis(x, self.x, self.w),
            axis(y, self.y, self.h),
            self.w,
            self.h,
        ))
    }
}

/// Virtual-input failure.
#[derive(Debug, Error)]
pub enum InputError {
    /// No compositor socket.
    #[error(transparent)]
    Discovery(#[from] DiscoveryError),
    /// A required global is not advertised.
    #[error("the compositor does not offer {0}")]
    MissingGlobal(&'static str),
    /// The seat has no keyboard (so no keymap to preserve).
    #[error("the seat has no keyboard capability")]
    NoKeyboard,
    /// The seat keymap could not be read or parsed.
    #[error("seat keymap: {0}")]
    Keymap(String),
    /// A value is unusable (e.g. an empty layout box).
    #[error("invalid input: {0}")]
    Invalid(String),
    /// The device handle was already destroyed.
    #[error("the virtual device is gone")]
    Gone,
    /// No answer from the input thread in time.
    #[error("virtual input timed out after {0:?}")]
    Timeout(Duration),
    /// The connection or its thread is gone.
    #[error("wayland connection lost: {0}")]
    Disconnected(String),
    /// Local I/O (memfd, keymap fd).
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// The seat's keymap as read at connect time.
#[derive(Debug, Clone)]
pub struct SeatKeymap {
    /// The bytes exactly as received (uploaded unchanged to the virtual keyboard).
    pub raw: Vec<u8>,
    /// Reverse index for text and chords.
    pub index: KeymapIndex,
}

// ------------------------------------------------------------------ handles

type Reply<T> = mpsc::Sender<Result<T, InputError>>;

enum Cmd {
    NewPointer(Reply<u32>),
    NewKeyboard(Reply<u32>),
    Motion {
        id: u32,
        abs: (u32, u32, u32, u32),
        reply: Reply<()>,
    },
    Button {
        id: u32,
        code: u32,
        pressed: bool,
        reply: Reply<()>,
    },
    Wheel {
        id: u32,
        steps: i32,
        reply: Reply<()>,
    },
    Stroke {
        id: u32,
        stroke: KeyStroke,
        reply: Reply<()>,
    },
    Release {
        id: u32,
        reply: Reply<()>,
    },
    Destroy {
        id: u32,
    },
    Shutdown,
}

#[derive(Default)]
struct Shared {
    alive: AtomicBool,
    foreign: AtomicU32,
    idled: AtomicU32,
    resumed: AtomicU32,
    idle: AtomicBool,
    error: Mutex<String>,
}

impl Shared {
    fn last_error(&self) -> String {
        self.error.lock().map(|e| e.clone()).unwrap_or_default()
    }
}

struct Inner {
    tx: Mutex<mpsc::Sender<Cmd>>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
    timeout: Duration,
}

impl Inner {
    fn call<T>(&self, make: impl FnOnce(Reply<T>) -> Cmd) -> Result<T, InputError> {
        if !self.shared.alive.load(Ordering::Acquire) {
            return Err(InputError::Disconnected(self.shared.last_error()));
        }
        let (reply, rx) = mpsc::channel();
        self.tx
            .lock()
            .map_err(|_| InputError::Disconnected("poisoned".into()))?
            .send(make(reply))
            .map_err(|_| InputError::Disconnected(self.shared.last_error()))?;
        match rx.recv_timeout(self.timeout) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(InputError::Timeout(self.timeout)),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(InputError::Disconnected(self.shared.last_error()))
            }
        }
    }

    fn post(&self, cmd: Cmd) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(cmd);
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.post(Cmd::Shutdown);
        if let Some(t) = self.thread.lock().ok().and_then(|mut t| t.take()) {
            let _ = t.join();
        }
    }
}

/// One pilot lease's connection to the seat (see the module docs).
pub struct SeatInput {
    inner: Arc<Inner>,
    keymap: Arc<SeatKeymap>,
}

impl std::fmt::Debug for SeatInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeatInput")
            .field("layouts", &self.keymap.index.layouts())
            .field("idle_watch", &self.idle_watch())
            .finish_non_exhaustive()
    }
}

impl SeatInput {
    /// Connects to the discovered session (see [`crate::discovery`]).
    pub fn connect(opts: InputOptions) -> Result<Self, InputError> {
        let path = discovery::find_socket()?;
        Self::connect_to(&path, opts)
    }

    /// Connects to an explicit socket path.
    pub fn connect_to(path: &Path, opts: InputOptions) -> Result<Self, InputError> {
        let conn = discovery::connect_path(path)?;
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let (init_tx, init_rx) = mpsc::sync_channel(1);
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("gents-input".into())
            .spawn(move || input_thread(conn, rx, thread_shared, opts, init_tx))?;
        let raw = match init_rx.recv() {
            Ok(Ok(raw)) => raw,
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(_) => {
                let _ = thread.join();
                return Err(InputError::Disconnected(shared.last_error()));
            }
        };
        let inner = Arc::new(Inner {
            tx: Mutex::new(tx),
            shared,
            thread: Mutex::new(Some(thread)),
            timeout: opts.call_timeout + opts.key_delay * 2,
        });
        let index = KeymapIndex::parse(&raw).map_err(|e| InputError::Keymap(e.to_string()))?;
        Ok(Self {
            inner,
            keymap: Arc::new(SeatKeymap { raw, index }),
        })
    }

    /// The keymap read from the seat at connect time.
    pub fn keymap(&self) -> &SeatKeymap {
        &self.keymap
    }

    /// Whether the connection is still up.
    pub fn is_alive(&self) -> bool {
        self.inner.shared.alive.load(Ordering::Acquire)
    }

    /// Whether operator-activity detection (input-idle notification) runs.
    pub fn idle_watch(&self) -> bool {
        self.inner.shared.idle.load(Ordering::Acquire)
    }

    /// Input events not caused by this connection since the last call
    /// (`None` without an idle notifier). Resets the counter.
    pub fn take_foreign_activity(&self) -> Option<u32> {
        self.idle_watch()
            .then(|| self.inner.shared.foreign.swap(0, Ordering::AcqRel))
    }

    /// Diagnostics: `(idled, resumed)` events seen since connect, ours included.
    pub fn idle_events(&self) -> (u32, u32) {
        let s = &self.inner.shared;
        (
            s.idled.load(Ordering::Acquire),
            s.resumed.load(Ordering::Acquire),
        )
    }

    /// Creates a virtual pointer on the seat (no events are sent).
    pub fn pointer(&self) -> Result<VirtualPointer, InputError> {
        let id = self.inner.call(Cmd::NewPointer)?;
        Ok(VirtualPointer {
            inner: self.inner.clone(),
            id,
        })
    }

    /// Creates a virtual keyboard and uploads the seat keymap to it.
    pub fn keyboard(&self) -> Result<VirtualKeyboard, InputError> {
        let id = self.inner.call(Cmd::NewKeyboard)?;
        Ok(VirtualKeyboard {
            inner: self.inner.clone(),
            id,
            keymap: self.keymap.clone(),
        })
    }
}

/// A `zwlr_virtual_pointer_v1` (destroyed, with buttons released, on drop).
pub struct VirtualPointer {
    inner: Arc<Inner>,
    id: u32,
}

impl std::fmt::Debug for VirtualPointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualPointer")
            .field("id", &self.id)
            .finish()
    }
}

impl VirtualPointer {
    /// Moves to the desktop point `(x, y)` (logical pixels) inside `layout`, then `frame`.
    pub fn motion_absolute(&self, x: f64, y: f64, layout: LayoutBox) -> Result<(), InputError> {
        let abs = layout
            .absolute(x, y)
            .ok_or_else(|| InputError::Invalid(format!("point ({x}, {y}) in {layout:?}")))?;
        let id = self.id;
        self.inner.call(|reply| Cmd::Motion { id, abs, reply })
    }

    /// Presses or releases `button`, then `frame`. On error every button is released.
    pub fn button(&self, button: PointerButton, pressed: bool) -> Result<(), InputError> {
        let id = self.id;
        self.inner.call(|reply| Cmd::Button {
            id,
            code: button.code(),
            pressed,
            reply,
        })
    }

    /// Vertical wheel by `steps` notches (positive scrolls down), then `frame`.
    pub fn wheel(&self, steps: i32) -> Result<(), InputError> {
        let id = self.id;
        self.inner.call(|reply| Cmd::Wheel { id, steps, reply })
    }

    /// Releases every pressed button.
    pub fn release_all(&self) -> Result<(), InputError> {
        let id = self.id;
        self.inner.call(|reply| Cmd::Release { id, reply })
    }
}

impl Drop for VirtualPointer {
    fn drop(&mut self) {
        self.inner.post(Cmd::Destroy { id: self.id });
    }
}

/// A `zwp_virtual_keyboard_v1` carrying the seat keymap (destroyed, with keys
/// released and modifiers cleared, on drop).
pub struct VirtualKeyboard {
    inner: Arc<Inner>,
    id: u32,
    keymap: Arc<SeatKeymap>,
}

impl std::fmt::Debug for VirtualKeyboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualKeyboard")
            .field("id", &self.id)
            .finish()
    }
}

impl VirtualKeyboard {
    /// The keymap this keyboard carries.
    pub fn keymap(&self) -> &KeymapIndex {
        &self.keymap.index
    }

    /// One stroke: set modifiers and group, press, delay, release, clear
    /// modifiers, delay. On error every key is released.
    pub fn stroke(&self, stroke: KeyStroke) -> Result<(), InputError> {
        let id = self.id;
        self.inner.call(|reply| Cmd::Stroke { id, stroke, reply })
    }

    /// Releases every pressed key and clears the modifiers.
    pub fn release_all(&self) -> Result<(), InputError> {
        let id = self.id;
        self.inner.call(|reply| Cmd::Release { id, reply })
    }
}

impl Drop for VirtualKeyboard {
    fn drop(&mut self) {
        self.inner.post(Cmd::Destroy { id: self.id });
    }
}

// ------------------------------------------------------------------ thread

struct Ptr {
    proxy: vp::ZwlrVirtualPointerV1,
    held: Held,
}

struct Kbd {
    proxy: vk::ZwpVirtualKeyboardV1,
    held: Held,
}

/// Pure bookkeeping of what a virtual device holds down, so every exit path
/// can release exactly that (unit-tested without a compositor).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Held {
    /// Pressed keycodes or button codes.
    pressed: BTreeSet<u32>,
    /// `(mods, group)` last sent; `None` before the first `modifiers`.
    sent: Option<(u32, u32)>,
}

impl Held {
    /// Before pressing `s`: the `modifiers` to send first, if they change.
    fn press_key(&mut self, s: KeyStroke) -> Option<(u32, u32)> {
        self.pressed.insert(s.keycode);
        let want = (s.mods, s.group);
        (self.sent != Some(want)).then(|| {
            self.sent = Some(want);
            want
        })
    }

    /// After releasing `s`: the `modifiers` that clear its modifiers, if any.
    fn release_key(&mut self, s: KeyStroke) -> Option<(u32, u32)> {
        self.pressed.remove(&s.keycode);
        (s.mods != 0).then(|| {
            self.sent = Some((0, s.group));
            (0, s.group)
        })
    }

    /// Everything to release: codes still down, and whether the modifiers
    /// (or group) must be reset. Leaves the state clean (idempotent).
    fn release_all(&mut self) -> (Vec<u32>, bool) {
        let codes: Vec<u32> = std::mem::take(&mut self.pressed).into_iter().collect();
        let reset = self.sent.is_some_and(|(m, g)| m != 0 || g != 0);
        if reset {
            self.sent = Some((0, 0));
        }
        (codes, reset)
    }
}

#[derive(Default)]
struct State {
    seat: Option<wl_seat::WlSeat>,
    seat_keyboard: bool,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    keymap: Option<Result<Vec<u8>, String>>,
    vpm: Option<vp_mgr::ZwlrVirtualPointerManagerV1>,
    vkm: Option<vk_mgr::ZwpVirtualKeyboardManagerV1>,
    idle_mgr: Option<idle_mgr::ExtIdleNotifierV1>,
    idle: Option<idle_note::ExtIdleNotificationV1>,
    /// Inside one of our injection roundtrips.
    injecting: bool,
    shared: Arc<Shared>,
    pointers: HashMap<u32, Ptr>,
    keyboards: HashMap<u32, Kbd>,
    next_id: u32,
}

struct Ctx<'a> {
    conn: &'a Connection,
    queue: &'a mut EventQueue<State>,
    qh: QueueHandle<State>,
    state: &'a mut State,
    raw_keymap: &'a [u8],
    opts: InputOptions,
    t0: Instant,
}

fn input_thread(
    conn: Connection,
    rx: mpsc::Receiver<Cmd>,
    shared: Arc<Shared>,
    opts: InputOptions,
    init: mpsc::SyncSender<Result<Vec<u8>, InputError>>,
) {
    let mut queue: EventQueue<State> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = State {
        shared: shared.clone(),
        ..State::default()
    };
    conn.display().get_registry(&qh, ());
    let init_result = (|| {
        // 1: globals (bound in the registry handler); 2: seat capabilities.
        for _ in 0..2 {
            queue
                .roundtrip(&mut state)
                .map_err(|e| InputError::Disconnected(e.to_string()))?;
        }
        let seat = state
            .seat
            .clone()
            .ok_or(InputError::MissingGlobal("wl_seat"))?;
        if state.vpm.is_none() {
            return Err(InputError::MissingGlobal("zwlr_virtual_pointer_manager_v1"));
        }
        if state.vkm.is_none() {
            return Err(InputError::MissingGlobal("zwp_virtual_keyboard_manager_v1"));
        }
        if !state.seat_keyboard {
            return Err(InputError::NoKeyboard);
        }
        state.keyboard = Some(seat.get_keyboard(&qh, ()));
        // 3: the keymap event.
        queue
            .roundtrip(&mut state)
            .map_err(|e| InputError::Disconnected(e.to_string()))?;
        let raw = match state.keymap.take() {
            Some(Ok(raw)) => raw,
            Some(Err(e)) => return Err(InputError::Keymap(e)),
            None => return Err(InputError::Keymap("no keymap event from the seat".into())),
        };
        if let (Some(mgr), Some(timeout)) = (&state.idle_mgr, opts.idle_timeout_ms) {
            state.idle = Some(if mgr.version() >= 2 {
                mgr.get_input_idle_notification(timeout, &seat, &qh, ())
            } else {
                mgr.get_idle_notification(timeout, &seat, &qh, ())
            });
            queue
                .roundtrip(&mut state)
                .map_err(|e| InputError::Disconnected(e.to_string()))?;
            shared.idle.store(true, Ordering::Release);
        }
        // Whatever the creation itself caused is not operator activity.
        shared.foreign.store(0, Ordering::Release);
        Ok(raw)
    })();
    let raw = match init_result {
        Ok(raw) => raw,
        Err(e) => {
            let _ = init.send(Err(e));
            return;
        }
    };
    shared.alive.store(true, Ordering::Release);
    let _ = init.send(Ok(raw.clone()));

    let mut ctx = Ctx {
        conn: &conn,
        queue: &mut queue,
        qh,
        state: &mut state,
        raw_keymap: &raw,
        opts,
        t0: Instant::now(),
    };
    let err = ctx.run(&rx);
    shared.alive.store(false, Ordering::Release);
    ctx.shutdown();
    if let Ok(mut e) = shared.error.lock() {
        *e = err;
    }
}

impl Ctx<'_> {
    fn run(&mut self, rx: &mpsc::Receiver<Cmd>) -> String {
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Cmd::Shutdown) => return "input session closed".into(),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return "input session dropped".into();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Err(e) = self.drain() {
                        return e;
                    }
                }
                Ok(cmd) => {
                    if let Err(e) = self.handle(cmd) {
                        return e;
                    }
                }
            }
        }
    }

    fn time(&self) -> u32 {
        // Millisecond timestamps with an undefined base; wraps after ~49 days.
        (self.t0.elapsed().as_millis() & u128::from(u32::MAX)) as u32
    }

    /// Reads and dispatches whatever is already on the socket (non-blocking).
    fn drain(&mut self) -> Result<(), String> {
        self.queue
            .dispatch_pending(self.state)
            .map_err(|e| format!("dispatch: {e}"))?;
        match self.conn.flush() {
            Ok(()) => {}
            Err(wayland_client::backend::WaylandError::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("flush: {e}")),
        }
        if let Some(guard) = self.queue.prepare_read() {
            let ready = {
                let fd = guard.connection_fd();
                let mut fds = [rustix::event::PollFd::new(
                    &fd,
                    rustix::event::PollFlags::IN,
                )];
                let zero = rustix::event::Timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                };
                matches!(rustix::event::poll(&mut fds, Some(&zero)), Ok(n) if n > 0)
            };
            if ready {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(e))
                        if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("read: {e}")),
                }
            }
        }
        self.queue
            .dispatch_pending(self.state)
            .map_err(|e| format!("dispatch: {e}"))?;
        Ok(())
    }

    /// Runs `send` (our requests) and a roundtrip with activity attributed to us.
    fn inject(&mut self, send: impl FnOnce(&mut State, u32)) -> Result<(), String> {
        self.drain()?;
        let t = self.time();
        self.state.injecting = true;
        send(self.state, t);
        let r = self.queue.roundtrip(self.state);
        self.state.injecting = false;
        r.map(|_| ()).map_err(|e| format!("roundtrip: {e}"))
    }

    /// Handles one command; `Err` ends the thread (connection broken).
    fn handle(&mut self, cmd: Cmd) -> Result<(), String> {
        match cmd {
            Cmd::Shutdown => Err("input session closed".into()),
            Cmd::NewPointer(reply) => {
                let r = self.new_pointer();
                let fatal = r.as_ref().err().and_then(fatal);
                let _ = reply.send(r);
                fatal.map_or(Ok(()), Err)
            }
            Cmd::NewKeyboard(reply) => {
                let r = self.new_keyboard();
                let fatal = r.as_ref().err().and_then(fatal);
                let _ = reply.send(r);
                fatal.map_or(Ok(()), Err)
            }
            Cmd::Motion { id, abs, reply } => {
                let Some(p) = self.state.pointers.get(&id).map(|p| p.proxy.clone()) else {
                    let _ = reply.send(Err(InputError::Gone));
                    return Ok(());
                };
                let r = self.inject(|_, t| {
                    p.motion_absolute(t, abs.0, abs.1, abs.2, abs.3);
                    p.frame();
                });
                answer(reply, r)
            }
            Cmd::Button {
                id,
                code,
                pressed,
                reply,
            } => {
                if !self.state.pointers.contains_key(&id) {
                    let _ = reply.send(Err(InputError::Gone));
                    return Ok(());
                }
                let r = self.inject(|s, t| {
                    if let Some(p) = s.pointers.get_mut(&id) {
                        p.proxy.button(
                            t,
                            code,
                            if pressed {
                                wl_pointer::ButtonState::Pressed
                            } else {
                                wl_pointer::ButtonState::Released
                            },
                        );
                        p.proxy.frame();
                        if pressed {
                            p.held.pressed.insert(code);
                        } else {
                            p.held.pressed.remove(&code);
                        }
                    }
                });
                if r.is_err() {
                    self.release_pointer(id);
                }
                answer(reply, r)
            }
            Cmd::Wheel { id, steps, reply } => {
                let Some(p) = self.state.pointers.get(&id).map(|p| p.proxy.clone()) else {
                    let _ = reply.send(Err(InputError::Gone));
                    return Ok(());
                };
                let r = self.inject(|_, t| {
                    let value = WHEEL_STEP * f64::from(steps);
                    if p.version() >= 2 {
                        p.axis_source(wl_pointer::AxisSource::Wheel);
                        p.axis_discrete(t, wl_pointer::Axis::VerticalScroll, value, steps);
                    } else {
                        p.axis(t, wl_pointer::Axis::VerticalScroll, value);
                    }
                    p.frame();
                });
                answer(reply, r)
            }
            Cmd::Stroke { id, stroke, reply } => {
                if !self.state.keyboards.contains_key(&id) {
                    let _ = reply.send(Err(InputError::Gone));
                    return Ok(());
                }
                let r = self.stroke(id, stroke);
                if r.is_err() {
                    self.release_keyboard(id);
                }
                answer(reply, r)
            }
            Cmd::Release { id, reply } => {
                if self.state.pointers.contains_key(&id) {
                    self.release_pointer(id);
                } else if self.state.keyboards.contains_key(&id) {
                    self.release_keyboard(id);
                } else {
                    let _ = reply.send(Err(InputError::Gone));
                    return Ok(());
                }
                let r = self.inject(|_, _| {});
                answer(reply, r)
            }
            Cmd::Destroy { id } => {
                self.destroy(id);
                self.inject(|_, _| {})
            }
        }
    }

    fn new_pointer(&mut self) -> Result<u32, InputError> {
        let mgr = self
            .state
            .vpm
            .clone()
            .ok_or(InputError::MissingGlobal("zwlr_virtual_pointer_manager_v1"))?;
        let proxy = mgr.create_virtual_pointer(self.state.seat.as_ref(), &self.qh, ());
        self.state.next_id += 1;
        let id = self.state.next_id;
        self.state.pointers.insert(
            id,
            Ptr {
                proxy,
                held: Held::default(),
            },
        );
        self.inject(|_, _| {}).map_err(InputError::Disconnected)?;
        Ok(id)
    }

    fn new_keyboard(&mut self) -> Result<u32, InputError> {
        let mgr = self
            .state
            .vkm
            .clone()
            .ok_or(InputError::MissingGlobal("zwp_virtual_keyboard_manager_v1"))?;
        let seat = self
            .state
            .seat
            .clone()
            .ok_or(InputError::MissingGlobal("wl_seat"))?;
        let shm = ShmFile::with_bytes("gents-keymap", self.raw_keymap)?;
        let size = u32::try_from(self.raw_keymap.len())
            .map_err(|_| InputError::Keymap("keymap too large".into()))?;
        let proxy = mgr.create_virtual_keyboard(&seat, &self.qh, ());
        proxy.keymap(KEYMAP_FORMAT_XKB_V1, shm.fd(), size);
        self.state.next_id += 1;
        let id = self.state.next_id;
        self.state.keyboards.insert(
            id,
            Kbd {
                proxy,
                held: Held::default(),
            },
        );
        // The fd is duplicated into the message on flush; the roundtrip also
        // surfaces a protocol error before any key is sent.
        self.inject(|_, _| {}).map_err(InputError::Disconnected)?;
        drop(shm);
        Ok(id)
    }

    fn stroke(&mut self, id: u32, s: KeyStroke) -> Result<(), String> {
        self.inject(|st, t| {
            if let Some(k) = st.keyboards.get_mut(&id) {
                if let Some((m, g)) = k.held.press_key(s) {
                    k.proxy.modifiers(m, 0, 0, g);
                }
                k.proxy.key(t, s.keycode, KEY_PRESSED);
            }
        })?;
        std::thread::sleep(self.opts.key_delay);
        self.inject(|st, t| {
            if let Some(k) = st.keyboards.get_mut(&id) {
                k.proxy.key(t, s.keycode, KEY_RELEASED);
                if let Some((m, g)) = k.held.release_key(s) {
                    k.proxy.modifiers(m, 0, 0, g);
                }
            }
        })?;
        std::thread::sleep(self.opts.key_delay);
        Ok(())
    }

    /// Releases every pressed key and clears the modifiers (no roundtrip).
    fn release_keyboard(&mut self, id: u32) {
        let t = self.time();
        if let Some(k) = self.state.keyboards.get_mut(&id) {
            let (codes, reset) = k.held.release_all();
            for code in codes {
                k.proxy.key(t, code, KEY_RELEASED);
            }
            if reset {
                k.proxy.modifiers(0, 0, 0, 0);
            }
        }
    }

    /// Releases every pressed button (no roundtrip).
    fn release_pointer(&mut self, id: u32) {
        let t = self.time();
        if let Some(p) = self.state.pointers.get_mut(&id) {
            let (codes, _) = p.held.release_all();
            for code in &codes {
                p.proxy.button(t, *code, wl_pointer::ButtonState::Released);
            }
            if !codes.is_empty() {
                p.proxy.frame();
            }
        }
    }

    fn destroy(&mut self, id: u32) {
        self.release_pointer(id);
        self.release_keyboard(id);
        if let Some(p) = self.state.pointers.remove(&id) {
            p.proxy.destroy();
        }
        if let Some(k) = self.state.keyboards.remove(&id) {
            k.proxy.destroy();
        }
    }

    /// Releases and destroys everything, best effort.
    fn shutdown(&mut self) {
        let ids: Vec<u32> = self
            .state
            .pointers
            .keys()
            .chain(self.state.keyboards.keys())
            .copied()
            .collect();
        for id in ids {
            self.destroy(id);
        }
        if let Some(n) = self.state.idle.take() {
            n.destroy();
        }
        if let Some(k) = self.state.keyboard.take()
            && k.version() >= 3
        {
            k.release();
        }
        let _ = self.queue.roundtrip(self.state);
    }
}

fn answer(reply: Reply<()>, r: Result<(), String>) -> Result<(), String> {
    match r {
        Ok(()) => {
            let _ = reply.send(Ok(()));
            Ok(())
        }
        Err(e) => {
            let _ = reply.send(Err(InputError::Disconnected(e.clone())));
            Err(e)
        }
    }
}

/// A creation error that also means the connection is broken.
fn fatal(e: &InputError) -> Option<String> {
    match e {
        InputError::Disconnected(m) => Some(m.clone()),
        _ => None,
    }
}

/// Reads `size` bytes of a keymap fd with `pread` (no `mmap`).
fn read_keymap(fd: OwnedFd, size: u32) -> Result<Vec<u8>, String> {
    let size = usize::try_from(size).map_err(|e| e.to_string())?;
    if size == 0 || size > MAX_KEYMAP_BYTES {
        return Err(format!("unusable keymap size {size}"));
    }
    let file = File::from(fd);
    let mut buf = vec![0u8; size];
    file.read_exact_at(&mut buf, 0)
        .map_err(|e| format!("reading the keymap fd: {e}"))?;
    Ok(buf)
}

// ------------------------------------------------------------------ dispatch

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        r: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = e
        {
            match interface.as_str() {
                // The first seat (`seat0`): Hyprland has exactly one.
                "wl_seat" if s.seat.is_none() => {
                    s.seat = Some(r.bind(name, version.min(5), qh, ()));
                }
                "zwlr_virtual_pointer_manager_v1" => {
                    s.vpm = Some(r.bind(name, version.min(2), qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" => s.vkm = Some(r.bind(name, 1, qh, ())),
                "ext_idle_notifier_v1" => {
                    s.idle_mgr = Some(r.bind(name, version.min(2), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_seat::WlSeat,
        e: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = e
        {
            s.seat_keyboard = caps.contains(wl_seat::Capability::Keyboard);
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        e: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Only the keymap matters: without a surface we never get key,
        // enter or modifiers events. Later keymap events (layout reload
        // mid-lease) are ignored: the lease keeps the keymap it started with.
        if let wl_keyboard::Event::Keymap { format, fd, size } = e
            && s.keymap.is_none()
        {
            s.keymap = Some(match format {
                WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) => read_keymap(fd, size),
                other => Err(format!("unsupported keymap format {other:?}")),
            });
        }
    }
}

impl Dispatch<idle_note::ExtIdleNotificationV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &idle_note::ExtIdleNotificationV1,
        e: idle_note::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            idle_note::Event::Idled => {
                s.shared.idled.fetch_add(1, Ordering::AcqRel);
            }
            idle_note::Event::Resumed => {
                s.shared.resumed.fetch_add(1, Ordering::AcqRel);
                if !s.injecting {
                    s.shared.foreign.fetch_add(1, Ordering::AcqRel);
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore vp_mgr::ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ignore vp::ZwlrVirtualPointerV1);
delegate_noop!(State: ignore vk_mgr::ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ignore vk::ZwpVirtualKeyboardV1);
delegate_noop!(State: ignore idle_mgr::ExtIdleNotifierV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_box_floors_and_clamps() {
        let b = LayoutBox {
            x: -100,
            y: 0,
            w: 1700,
            h: 1040,
        };
        assert_eq!(b.absolute(-100.0, 0.0), Some((0, 0, 1700, 1040)));
        assert_eq!(b.absolute(100.625, 50.99), Some((200, 50, 1700, 1040)));
        // Outside the box: clamped to the last pixel, never past the extent.
        assert_eq!(b.absolute(5000.0, -9.0), Some((1699, 0, 1700, 1040)));
        assert_eq!(b.absolute(f64::NAN, 0.0), None);
        let empty = LayoutBox { w: 0, ..b };
        assert_eq!(empty.absolute(0.0, 0.0), None);
    }

    fn ks(keycode: u32, mods: u32, group: u32) -> KeyStroke {
        KeyStroke {
            keycode,
            mods,
            group,
        }
    }

    #[test]
    fn held_keys_and_modifiers_are_always_released() {
        let mut h = Held::default();
        // Shift+h: modifiers first, then the key; release clears the modifiers.
        assert_eq!(h.press_key(ks(35, 1, 0)), Some((1, 0)));
        assert_eq!(h.release_key(ks(35, 1, 0)), Some((0, 0)));
        // Plain e: modifiers already right, nothing extra.
        assert_eq!(h.press_key(ks(18, 0, 0)), None);
        assert_eq!(h.release_key(ks(18, 0, 0)), None);
        assert_eq!(h.release_all(), (vec![], false));
        // A stroke that fails after the press (connection error, stop):
        // release_all releases the key and resets modifiers and group.
        assert_eq!(h.press_key(ks(30, 0x84, 1)), Some((0x84, 1)));
        assert_eq!(h.release_all(), (vec![30], true));
        // Idempotent: nothing is left to release.
        assert_eq!(h.release_all(), (vec![], false));
        assert_eq!(
            h,
            Held {
                pressed: BTreeSet::new(),
                sent: Some((0, 0))
            }
        );
        // Group-only state is reset too (a non-default layout group).
        h.press_key(ks(40, 0, 1));
        h.release_key(ks(40, 0, 1));
        assert_eq!(h.release_all(), (vec![], true));
        // Buttons share the bookkeeping.
        let mut b = Held::default();
        b.pressed.insert(BTN_LEFT);
        b.pressed.insert(BTN_RIGHT);
        assert_eq!(b.release_all(), (vec![BTN_LEFT, BTN_RIGHT], false));
    }

    #[test]
    fn buttons_are_evdev_codes() {
        assert_eq!(PointerButton::Left.code(), 0x110);
        assert_eq!(PointerButton::Right.code(), 0x111);
        assert_eq!(PointerButton::Middle.code(), 0x112);
    }

    #[test]
    fn keymap_fd_is_read_with_pread() {
        let shm = ShmFile::with_bytes("t", b"xkb_keymap {};\0").unwrap();
        let fd = shm.fd().try_clone_to_owned().unwrap();
        assert_eq!(read_keymap(fd, 15).unwrap(), b"xkb_keymap {};\0");
        let fd = shm.fd().try_clone_to_owned().unwrap();
        assert!(read_keymap(fd, 0).is_err());
        let fd = shm.fd().try_clone_to_owned().unwrap();
        assert!(read_keymap(fd, 64).is_err(), "short file");
    }

    #[test]
    fn connecting_to_nothing_is_a_typed_error() {
        let dir = std::env::temp_dir().join("gents-no-such-wayland-socket");
        assert!(matches!(
            SeatInput::connect_to(&dir, InputOptions::default()),
            Err(InputError::Discovery(_))
        ));
    }
}
