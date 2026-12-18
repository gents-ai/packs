//! Versioned daemon ⇄ plugin protocol (design §7): loopback HTTP/JSON, Bearer token.
//!
//! Every endpoint is `POST` (see [`paths`]). Requests reject unknown fields so
//! a drifting client fails loudly; responses tolerate additions.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::coords::{ImageMap, Rect};
use crate::grammar::{self, Command, ScriptError};

/// Protocol version spoken by this crate; checked by `/v1/hello`.
pub const PROTOCOL_VERSION: u32 = 1;
/// Oldest peer protocol this crate accepts.
pub const MIN_PROTOCOL_VERSION: u32 = 1;
/// Default `observe.max_width`.
pub const DEFAULT_MAX_WIDTH: u32 = 1280;
/// Upper bound for `observe.max_width`.
pub const MAX_MAX_WIDTH: u32 = 2560;
/// Upper bound for `observe.element_limit`.
pub const MAX_ELEMENT_LIMIT: u32 = 2000;

/// Endpoint paths.
pub mod paths {
    /// Version handshake.
    pub const HELLO: &str = "/v1/hello";
    /// Environment checks.
    pub const DOCTOR: &str = "/v1/doctor";
    /// Monitors, workspaces and windows.
    pub const WINDOWS: &str = "/v1/windows";
    /// Capture one window: image plus element table.
    pub const OBSERVE: &str = "/v1/observe";
    /// Run command lines.
    pub const ACT: &str = "/v1/act";
    /// Cancel in-flight work and bump the stop generation.
    pub const STOP: &str = "/v1/stop";
    /// Read-only daemon state.
    pub const STATUS: &str = "/v1/status";
    /// Start, stop or query a screen recording.
    pub const RECORD: &str = "/v1/record";
    /// Save a full-resolution screenshot.
    pub const SCREENSHOT: &str = "/v1/screenshot";
}

/// Error parsing a `wN` / `#N` reference.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {what} {got:?}: expected {form} with N in 1..={max}")]
pub struct RefError {
    /// Kind of reference.
    pub what: &'static str,
    /// Expected form, e.g. `wN`.
    pub form: &'static str,
    /// Largest accepted index.
    pub max: u32,
    /// The rejected text.
    pub got: String,
}

macro_rules! ref_type {
    ($(#[$doc:meta])* $name:ident, $prefix:literal, $max:expr, $what:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u32);

        impl $name {
            /// Largest accepted index.
            pub const MAX: u32 = $max;

            /// Builds a reference; `None` outside `1..=MAX`.
            pub const fn new(n: u32) -> Option<Self> {
                if n >= 1 && n <= Self::MAX { Some(Self(n)) } else { None }
            }

            /// The 1-based index.
            pub const fn get(self) -> u32 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }

        impl FromStr for $name {
            type Err = RefError;

            fn from_str(s: &str) -> Result<Self, RefError> {
                let err = || RefError { what: $what, form: concat!($prefix, "N"), max: Self::MAX, got: s.to_owned() };
                let digits = s.strip_prefix($prefix).ok_or_else(err)?;
                if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(err());
                }
                digits.parse().ok().and_then(Self::new).ok_or_else(err)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

ref_type!(
    /// A window reference `wN` from `/v1/windows`, stable for the daemon's lifetime.
    WindowRef, "w", 9_999, "window reference"
);
ref_type!(
    /// An element reference `#N`, meaningful only within its snapshot.
    ElementRef, "#", 100_000, "element reference"
);

/// How `act` may touch the desktop (design §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Parse, resolve and run the policy; no side effects.
    DryRun,
    /// Element actions, per-window chords, launches and agent-workspace moves.
    #[default]
    Assist,
    /// Everything, including the virtual pointer and keyboard.
    Pilot,
}

impl Mode {
    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DryRun => "dry_run",
            Self::Assist => "assist",
            Self::Pilot => "pilot",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Machine-readable error codes for non-2xx responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Missing or wrong Bearer token.
    Unauthorized,
    /// The peer's protocol version is not supported.
    UnsupportedProtocol,
    /// Malformed or invalid request.
    BadRequest,
    /// Unknown window, snapshot or element.
    NotFound,
    /// The session is locked.
    Locked,
    /// The policy never allows this (e.g. observing a password manager).
    Denied,
    /// A confirmation prompt is pending.
    PromptPending,
    /// The snapshot expired or predates the latest stop.
    StaleSnapshot,
    /// The backend is not available.
    Unavailable,
    /// The endpoint exists but this daemon version does not implement it yet.
    NotImplemented,
    /// Unexpected daemon failure.
    Internal,
    /// Another `act` holds the pilot lease (one pilot batch at a time).
    PilotBusy,
    /// A recording is already running (one at a time).
    RecordingBusy,
    /// The operator did not answer the confirmation prompt, or no prompt
    /// could be shown; nothing was done.
    NeedsConfirmation,
}

/// Body of every error response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// Stable code.
    pub code: ErrorCode,
    /// Human-readable explanation.
    pub message: String,
}

/// The peer speaks an unsupported protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "protocol {peer} is not supported (supported: {MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}); upgrade the gents-desktop package and the hyprland pack together"
)]
pub struct ProtocolMismatch {
    /// Version announced by the peer.
    pub peer: u32,
}

/// Accepts a peer version within `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION`.
pub fn check_protocol(peer: u32) -> Result<(), ProtocolMismatch> {
    if (MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&peer) {
        Ok(())
    } else {
        Err(ProtocolMismatch { peer })
    }
}

// ---------------------------------------------------------------- hello

/// `POST /v1/hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelloRequest {
    /// Client protocol version.
    pub protocol: u32,
    /// Client name, e.g. `gents/hyprland`.
    pub client: String,
    /// Client version.
    pub client_version: String,
}

/// Reply to `/v1/hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResponse {
    /// Daemon protocol version.
    pub protocol: u32,
    /// Daemon package version.
    pub daemon_version: String,
    /// Active compositor backend, e.g. `hyprland`.
    pub backend: String,
    /// Compositor version, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compositor_version: Option<String>,
}

// ---------------------------------------------------------------- doctor

/// `POST /v1/doctor`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorRequest {}

/// Outcome of one doctor check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// Works.
    Ok,
    /// Works with caveats.
    Warn,
    /// Broken.
    Fail,
    /// Not checked.
    Skipped,
}

/// One doctor check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    /// Stable check name, e.g. `a11y_bus`.
    pub name: String,
    /// Outcome.
    pub status: CheckStatus,
    /// Explanation or fix hint.
    pub detail: String,
}

/// Reply to `/v1/doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorResponse {
    /// Daemon package version.
    pub daemon_version: String,
    /// Active backend.
    pub backend: String,
    /// Individual checks.
    pub checks: Vec<DoctorCheck>,
}

// ---------------------------------------------------------------- windows

/// `POST /v1/windows`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowsRequest {
    /// Only list windows on this workspace.
    #[serde(default)]
    pub workspace: Option<String>,
}

/// A monitor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    /// Connector name, e.g. `eDP-1`.
    pub name: String,
    /// Logical geometry in desktop pixels.
    pub geometry: Rect,
    /// Output scale.
    pub scale: f64,
    /// Whether it has focus.
    pub focused: bool,
    /// Visible workspace.
    pub active_workspace: String,
}

/// A workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    /// Name, e.g. `1`, `gents` (the agent workspace) or `special:scratch`.
    pub name: String,
    /// Monitor it lives on.
    pub monitor: String,
    /// Number of windows.
    pub windows: u32,
    /// Whether the operator currently sees it.
    pub visible: bool,
}

/// A toplevel window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Reference used in commands.
    pub id: WindowRef,
    /// Compositor address (Hyprland `0x…`).
    pub address: String,
    /// Owning process.
    pub pid: u32,
    /// Window class / app id.
    pub class: String,
    /// Title.
    pub title: String,
    /// Workspace name.
    pub workspace: String,
    /// Monitor name.
    pub monitor: String,
    /// Geometry in desktop pixels.
    pub geometry: Rect,
    /// Whether it has keyboard focus.
    pub focused: bool,
    /// Whether an accessibility tree is available.
    pub a11y: bool,
    /// The compositor's `ext-foreign-toplevel` identifier, used for capture
    /// (Hyprland `stableId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toplevel_id: Option<String>,
    /// Focus recency, 0 = most recently focused (Hyprland `focusHistoryID`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_rank: Option<u32>,
}

/// Reply to `/v1/windows`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowsResponse {
    /// Current stop generation.
    pub generation: u64,
    /// Monitors.
    pub monitors: Vec<MonitorInfo>,
    /// Workspaces.
    pub workspaces: Vec<WorkspaceInfo>,
    /// Windows (deny-listed classes are listed but never observed).
    pub windows: Vec<WindowInfo>,
}

// ---------------------------------------------------------------- observe

/// Which window `observe` captures; on the wire `"wN"`, `"focused"` or `"agent"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowTarget {
    /// The focused window in the agent workspace (default).
    #[default]
    Agent,
    /// The operator's focused window.
    Focused,
    /// A specific window.
    Window(WindowRef),
}

impl fmt::Display for WindowTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Agent => f.write_str("agent"),
            Self::Focused => f.write_str("focused"),
            Self::Window(w) => w.fmt(f),
        }
    }
}

impl FromStr for WindowTarget {
    type Err = RefError;

    fn from_str(s: &str) -> Result<Self, RefError> {
        match s {
            "agent" => Ok(Self::Agent),
            "focused" => Ok(Self::Focused),
            _ => s.parse().map(Self::Window),
        }
    }
}

impl Serialize for WindowTarget {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for WindowTarget {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

fn yes() -> bool {
    true
}

fn default_max_width() -> u32 {
    DEFAULT_MAX_WIDTH
}

/// `POST /v1/observe`. OCR is done by the plugin (via `gents/ocr`), not the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObserveRequest {
    /// Window to capture.
    #[serde(default)]
    pub window: WindowTarget,
    /// Return an image.
    #[serde(default = "yes")]
    pub image: bool,
    /// Return the element table.
    #[serde(default = "yes")]
    pub elements: bool,
    /// Maximum image width (64..=2560).
    #[serde(default = "default_max_width")]
    pub max_width: u32,
    /// Maximum number of elements (1..=2000); daemon default when absent.
    #[serde(default)]
    pub element_limit: Option<u32>,
}

impl Default for ObserveRequest {
    fn default() -> Self {
        Self {
            window: WindowTarget::Agent,
            image: true,
            elements: true,
            max_width: DEFAULT_MAX_WIDTH,
            element_limit: None,
        }
    }
}

impl ObserveRequest {
    /// Checks the numeric bounds.
    pub fn validate(&self) -> Result<(), String> {
        if !(64..=MAX_MAX_WIDTH).contains(&self.max_width) {
            return Err(format!("max_width must be within 64..={MAX_MAX_WIDTH}"));
        }
        if self
            .element_limit
            .is_some_and(|n| !(1..=MAX_ELEMENT_LIMIT).contains(&n))
        {
            return Err(format!(
                "element_limit must be within 1..={MAX_ELEMENT_LIMIT}"
            ));
        }
        Ok(())
    }
}

/// A per-call, per-window snapshot (design §5). `#N` and `@x,y` resolve only within it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Opaque id, see [`crate::snapshot::snapshot_id`].
    pub id: String,
    /// Captured window.
    pub window: WindowRef,
    /// Stop generation when it was taken.
    pub generation: u64,
    /// Creation time, milliseconds since the Unix epoch.
    pub created_ms: u64,
    /// Lifetime in milliseconds.
    pub ttl_ms: u64,
    /// Image → desktop mapping; `None` when no image was captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_map: Option<ImageMap>,
}

/// One accessible element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Element {
    /// Reference within the snapshot.
    pub id: ElementRef,
    /// AT-SPI role name, e.g. `push button`.
    pub role: String,
    /// Accessible name (label).
    pub name: String,
    /// Current value; masked for sensitive fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// States, e.g. `focusable`, `enabled`, `editable`.
    #[serde(default)]
    pub states: Vec<String>,
    /// Bounds in desktop pixels.
    pub bounds: Rect,
    /// Available actions, e.g. `press`, `set`, `insert`.
    #[serde(default)]
    pub actions: Vec<String>,
}

/// Replacement for values of sensitive elements.
pub const MASK: &str = "••••";

impl Element {
    /// Replaces the value with [`MASK`] when the element is a password field
    /// or its label looks sensitive (see [`crate::policy::is_sensitive_element`]).
    pub fn mask_sensitive(&mut self) {
        if crate::policy::is_sensitive_element(&self.role, &self.name) && self.value.is_some() {
            self.value = Some(MASK.to_owned());
        }
    }

    /// Compact text line for model output (design §4), e.g.
    /// `#7 push-button "Send" focusable enabled [812,640 96x32]`.
    pub fn to_line(&self) -> String {
        let mut out = format!(
            "{} {} {}",
            self.id,
            self.role.trim().replace(' ', "-"),
            grammar::quote(&self.name)
        );
        for s in &self.states {
            out.push(' ');
            out.push_str(s);
        }
        if let Some(v) = &self.value {
            out.push_str(" value=");
            out.push_str(&grammar::quote(v));
        }
        out.push(' ');
        out.push_str(&self.bounds.to_string());
        out
    }
}

/// Encoded image returned by `observe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePayload {
    /// MIME type, e.g. `image/jpeg`.
    pub mime: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Base64 data.
    pub data_base64: String,
}

/// Reply to `/v1/observe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObserveResponse {
    /// The new snapshot.
    pub snapshot: Snapshot,
    /// The captured window.
    pub window: WindowInfo,
    /// The image, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImagePayload>,
    /// Elements, when requested.
    #[serde(default)]
    pub elements: Vec<Element>,
    /// True when the element table hit a node/time budget or the limit.
    #[serde(default)]
    pub truncated: bool,
}

// ---------------------------------------------------------------- act

/// Per-call view choice of an `act` batch (`ActRequest::view`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// Switch the operator's view to the agent workspace so they can watch
    /// and step in (a `special:` agent workspace is shown).
    Follow,
    /// Work in the agent workspace without switching the operator's view;
    /// pilot gives their window and workspace back afterwards.
    Background,
}

impl View {
    /// Wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Follow => "follow",
            Self::Background => "background",
        }
    }
}

impl fmt::Display for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `POST /v1/act`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActRequest {
    /// 1..=32 command lines (design §5).
    pub lines: Vec<String>,
    /// Mode; `assist` by default.
    #[serde(default)]
    pub mode: Mode,
    /// Snapshot id; required when a line uses `#N` or `@x,y`.
    #[serde(default)]
    pub snapshot: Option<String>,
    /// Follow view for this call; `None` is the daemon default (follow,
    /// unless the operator set `GENTS_DESKTOP_FOLLOW=0`). Omitted on the wire
    /// when `None`, so older daemons keep accepting requests without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<View>,
}

impl ActRequest {
    /// Parses all lines and checks that a snapshot is given when one is needed.
    pub fn commands(&self) -> Result<Vec<Command>, ScriptError> {
        let cmds = grammar::parse_script(&self.lines)?;
        if self.snapshot.is_none()
            && let Some(i) = cmds.iter().position(Command::needs_snapshot)
        {
            return Err(ScriptError::SnapshotRequired { line: i + 1 });
        }
        Ok(cmds)
    }
}

/// Outcome of one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineStatus {
    /// Executed.
    Done,
    /// Not executed (dry run, earlier failure, stop or deadline; see `code`).
    Skipped,
    /// Refused by policy, mode or operator.
    Denied,
    /// Needs operator confirmation that was not given in time.
    NeedsConfirmation,
    /// Attempted and failed (e.g. target changed).
    Failed,
}

/// Non-policy result codes; policy codes come from [`crate::policy::Reason::code`].
pub mod codes {
    /// Dry run: the line would run.
    pub const DRY_RUN: &str = "dry_run";
    /// Not run because an earlier line did not complete.
    pub const NOT_REACHED: &str = "not_reached";
    /// Not run because `stop` was called.
    pub const STOPPED: &str = "stopped";
    /// Not run because the act deadline passed.
    pub const DEADLINE: &str = "deadline";
    /// The operator chose Deny in the prompt.
    pub const DENIED_BY_OPERATOR: &str = "denied_by_operator";
    /// The prompt timed out.
    pub const PROMPT_TIMEOUT: &str = "prompt_timeout";
    /// The target no longer matches the snapshot.
    pub const TARGET_CHANGED: &str = "target_changed";
    /// The session is locked.
    pub const LOCKED: &str = "locked";
    /// Dry run: the line would ask the operator first (the policy reason is in `detail`).
    pub const WOULD_CONFIRM: &str = "would_confirm";
    /// The element lacks the interface for a background action; only pilot
    /// input (keyboard focus) can do it (e.g. Chromium has no `EditableText`).
    pub const NEEDS_PILOT: &str = "needs_pilot";
    /// The command is not implemented by this daemon yet (pilot input before M6).
    pub const NOT_IMPLEMENTED: &str = "not_implemented";
    /// No confirmation prompt can be shown (no notifier with `actions`).
    pub const PROMPT_UNAVAILABLE: &str = "prompt_unavailable";
    /// Another confirmation prompt is already waiting for the operator.
    pub const PROMPT_PENDING: &str = "prompt_pending";
    /// The snapshot or its element handles are gone (expired, evicted, stopped).
    pub const STALE_SNAPSHOT: &str = "stale_snapshot";
    /// A window, element or `.desktop` entry was not found.
    pub const NOT_FOUND: &str = "not_found";
    /// The backend refused or failed the action.
    pub const BACKEND_ERROR: &str = "backend_error";
    /// A bounded `wait for …` ran out of time.
    pub const WAIT_TIMEOUT: &str = "wait_timeout";
    /// The request cannot be done this way (e.g. a `Terminal=true` entry).
    pub const UNSUPPORTED: &str = "unsupported";
    /// Pilot: the operator moved the pointer or used the keyboard; the batch
    /// stopped and the rest was skipped.
    pub const OPERATOR_TOOK_OVER: &str = "operator_took_over";
    /// Pilot: the target window lost keyboard focus (or could not get it)
    /// right before input; the batch stopped.
    pub const FOCUS_LOST: &str = "focus_lost";
    /// Pilot `set`/`insert`: the element did not report focus after `grab_focus`.
    pub const FOCUS_FAILED: &str = "focus_failed";
    /// Pilot pointer: the window moved, resized or changed scale since the snapshot.
    pub const WINDOW_MOVED: &str = "window_moved";
    /// Pilot pointer: the point is outside the visible part of the target window.
    pub const OUTSIDE_WINDOW: &str = "outside_window";
    /// Pilot keyboard: characters the current keyboard layout cannot type.
    pub const UNREACHABLE_TEXT: &str = "unreachable_text";
    /// Pilot: the "agent is driving" indicator could not be shown, so no input is sent.
    pub const INDICATOR_FAILED: &str = "indicator_failed";
    /// Pilot: virtual input (pointer, keyboard, takeover detection) is unavailable.
    pub const INPUT_UNAVAILABLE: &str = "input_unavailable";
    /// `browse`: no file manager is registered for folders (`inode/directory`).
    pub const NO_FILE_MANAGER: &str = "no_file_manager";
    /// `browse`: the folder is not usable (relative, `~user`, not a folder).
    pub const INVALID_PATH: &str = "invalid_path";
}

/// Result of one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineResult {
    /// 1-based line number.
    pub line: u32,
    /// Canonical text of the command.
    pub command: String,
    /// Outcome.
    pub status: LineStatus,
    /// Stable machine code (policy reason or one of [`codes`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Human-readable detail.
    pub detail: String,
}

/// Overall outcome of an `act` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActStatus {
    /// Every line ran.
    Done,
    /// Some lines ran, then one did not (denied, failed, stop, deadline …).
    Partial,
    /// Nothing ran; the first blocking line was denied.
    Denied,
    /// Nothing ran; the first blocking line needs confirmation.
    NeedsConfirmation,
    /// Nothing ran; the first blocking line failed, or everything was skipped.
    Failed,
    /// Dry run: nothing was meant to run.
    DryRun,
}

impl ActStatus {
    /// Aggregates per-line results into the overall status.
    pub fn aggregate(mode: Mode, results: &[LineResult]) -> Self {
        if mode == Mode::DryRun {
            return Self::DryRun;
        }
        let done = results
            .iter()
            .filter(|r| r.status == LineStatus::Done)
            .count();
        if !results.is_empty() && done == results.len() {
            return Self::Done;
        }
        if done > 0 {
            return Self::Partial;
        }
        match results
            .iter()
            .map(|r| r.status)
            .find(|s| *s != LineStatus::Skipped)
        {
            Some(LineStatus::Denied) => Self::Denied,
            Some(LineStatus::NeedsConfirmation) => Self::NeedsConfirmation,
            _ => Self::Failed,
        }
    }
}

/// Reply to `/v1/act`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActResponse {
    /// Overall outcome.
    pub status: ActStatus,
    /// Mode that was used.
    pub mode: Mode,
    /// Stop generation the call ran under.
    pub generation: u64,
    /// Snapshot used, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    /// One entry per input line, in order.
    pub results: Vec<LineResult>,
    /// Pilot lease summary (`mode: pilot` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pilot: Option<PilotReport>,
    /// Follow view: present when follow is on and the batch targets the
    /// agent workspace (additive; older daemons omit it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewReport>,
}

/// The follow-view switch of one `act` batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewReport {
    /// The daemon switched the operator's view to the agent workspace before
    /// the first line (`false`: it was already visible, a dry run, or the
    /// switch failed; the first line's `detail` says which).
    pub switched: bool,
    /// The agent workspace as `op=windows` names it, e.g. `gents`.
    pub workspace: String,
}

/// What a pilot lease did to the operator's desktop and how it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PilotReport {
    /// Focus was borrowed (the target was focused; a hidden workspace it is
    /// on may have been shown).
    pub borrowed_focus: bool,
    /// The lease's end state was put in place (`true` when nothing had to be
    /// done). Follow off: the operator's window, workspace and agent
    /// workspace visibility are back as before. Follow on: the view stays on
    /// the agent workspace (the operator is watching) and keyboard focus went
    /// back to the operator's window only if that window is in view. Keys,
    /// buttons and window borders are released/reset in both cases.
    pub restored: bool,
    /// Why the lease ended early, if it did (a line code such as `operator_took_over`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_by: Option<String>,
    /// Restore and indicator notes for the agent.
    pub detail: String,
    /// Path of the audit recording of this batch (`GENTS_DESKTOP_RECORD_PILOT=1`;
    /// additive, omitted otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<String>,
}

// ---------------------------------------------------------------- stop / status

/// `POST /v1/stop`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopRequest {
    /// Optional reason for logs.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Reply to `/v1/stop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopResponse {
    /// The new stop generation; older snapshots are now rejected.
    pub generation: u64,
    /// Whether an `act` call was in flight.
    pub cancelled: bool,
}

/// `POST /v1/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusRequest {}

/// What the daemon is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonState {
    /// Nothing in flight.
    Idle,
    /// An assist `act` is running.
    Acting,
    /// A pilot lease is active.
    Pilot,
    /// A confirmation prompt is waiting for the operator.
    PromptPending,
}

/// Reply to `/v1/status` (also `gents-desktopd status --json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusResponse {
    /// Current state.
    pub state: DaemonState,
    /// Current stop generation.
    pub generation: u64,
    /// Mode of the in-flight `act`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// When the current state began (ms since epoch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Whether the session is locked.
    pub locked: bool,
    /// Daemon package version.
    pub daemon_version: String,
    /// The running screen recording, if any (additive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<RecordingStatus>,
}

// ---------------------------------------------------------------- record

/// Default `record.fps`.
pub const DEFAULT_RECORD_FPS: u32 = 10;
/// Upper bound of `record.fps`.
pub const MAX_RECORD_FPS: u32 = 30;
/// Default `record.max_secs`.
pub const DEFAULT_RECORD_SECS: u32 = 60;
/// Upper bound of `record.max_secs`.
pub const MAX_RECORD_SECS: u32 = 600;

/// What `POST /v1/record` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordAction {
    /// Start a recording (one at a time).
    Start,
    /// Stop the recording and return its result and contact sheet (also
    /// returns the result of a recording that already ended on its own).
    Stop,
    /// Report the running recording and the last result (no image).
    #[default]
    Status,
}

/// Which monitor an output recording captures; on the wire `"agent"` (the
/// monitor showing the agent workspace) or a connector name like `"eDP-1"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputTarget {
    /// The monitor currently showing the agent workspace.
    Agent,
    /// A monitor by connector name.
    Named(String),
}

impl fmt::Display for OutputTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Agent => f.write_str("agent"),
            Self::Named(n) => f.write_str(n),
        }
    }
}

impl Serialize for OutputTarget {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for OutputTarget {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s.is_empty() || s.len() > 64 || s.chars().any(char::is_control) {
            return Err(serde::de::Error::custom(
                "output must be \"agent\" or a monitor name such as \"eDP-1\"",
            ));
        }
        Ok(if s == "agent" {
            Self::Agent
        } else {
            Self::Named(s)
        })
    }
}

/// What a recording captures: `{"window": "agent"|"focused"|"wN"}` or
/// `{"output": "agent"|"<name>"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordTarget {
    /// One window (works on hidden workspaces; never switches the view).
    Window(WindowTarget),
    /// A whole monitor (always asks the operator first).
    Output(OutputTarget),
}

impl Default for RecordTarget {
    fn default() -> Self {
        Self::Window(WindowTarget::Agent)
    }
}

/// `POST /v1/record`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordRequest {
    /// `start`, `stop` or `status` (default).
    #[serde(default)]
    pub action: RecordAction,
    /// `start` only; default `{"window": "agent"}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<RecordTarget>,
    /// `start` only: frames per second, 1..=30 (default 10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    /// `start` only: auto-stop after this many seconds, 1..=600 (default 60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_secs: Option<u32>,
}

impl RecordRequest {
    /// Checks the bounds and that start-only fields come with `start`.
    pub fn validate(&self) -> Result<(), String> {
        if self.action != RecordAction::Start
            && (self.target.is_some() || self.fps.is_some() || self.max_secs.is_some())
        {
            return Err("target, fps and max_secs only go with action \"start\"".into());
        }
        if self.fps.is_some_and(|f| !(1..=MAX_RECORD_FPS).contains(&f)) {
            return Err(format!("fps must be within 1..={MAX_RECORD_FPS}"));
        }
        if self
            .max_secs
            .is_some_and(|s| !(1..=MAX_RECORD_SECS).contains(&s))
        {
            return Err(format!("max_secs must be within 1..={MAX_RECORD_SECS}"));
        }
        Ok(())
    }

    /// Frames per second with the default applied.
    pub fn fps_or_default(&self) -> u32 {
        self.fps.unwrap_or(DEFAULT_RECORD_FPS)
    }

    /// Auto-stop seconds with the default applied.
    pub fn max_secs_or_default(&self) -> u32 {
        self.max_secs.unwrap_or(DEFAULT_RECORD_SECS)
    }
}

/// The running recording (`/v1/status` and `/v1/record`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingStatus {
    /// What is recorded, e.g. `w3 (chromium)` or `output eDP-1`.
    pub target: String,
    /// Start time, ms since the Unix epoch.
    pub since_ms: u64,
    /// The video file being written.
    pub path: String,
    /// Frames per second.
    #[serde(default)]
    pub fps: u32,
    /// Auto-stop after this many seconds.
    #[serde(default)]
    pub max_secs: u32,
    /// Started by a pilot batch (`GENTS_DESKTOP_RECORD_PILOT=1`).
    #[serde(default)]
    pub pilot: bool,
}

/// Where the time per frame went (milliseconds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct RecordTimings {
    /// Average request → ready of a new frame (includes waiting for damage).
    pub capture_avg_ms: f64,
    /// Slowest capture.
    pub capture_max_ms: f64,
    /// Average scale/convert of a frame for the encoder.
    pub render_avg_ms: f64,
    /// Average time ffmpeg took to accept one frame.
    pub write_avg_ms: f64,
    /// Slowest frame write.
    pub write_max_ms: f64,
    /// Frames with new content (the rest repeat the previous frame).
    pub fresh_frames: u64,
}

/// How a recording ended and what it produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordResult {
    /// What was recorded.
    pub target: String,
    /// The video file.
    pub path: String,
    /// Wall-clock length of the recording.
    pub duration_ms: u64,
    /// Frames written.
    pub frames: u64,
    /// Frame slots lost because capture or the encoder fell behind.
    pub dropped: u64,
    /// Video width.
    pub width: u32,
    /// Video height.
    pub height: u32,
    /// Encoder, e.g. `h264` or `vp9`.
    pub codec: String,
    /// Why it ended: `stop_requested`, `stopped`, `locked`, `window_closed`,
    /// `max_secs`, `shutdown`, `denied_window`, `pilot_finished`,
    /// `capture_failed` or `encoder_failed`.
    pub ended_by: String,
    /// File size after finalising.
    #[serde(default)]
    pub size_bytes: u64,
    /// Frames per second.
    #[serde(default)]
    pub fps: u32,
    /// Per-frame timings.
    #[serde(default)]
    pub timings: RecordTimings,
    /// Time (ms from the start) of each contact-sheet tile, left to right,
    /// top to bottom.
    #[serde(default)]
    pub sheet_ms: Vec<u64>,
    /// What went wrong, if finalising or capture failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `POST /v1/screenshot`: save one full-resolution PNG of a window or output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotRequest {
    /// Default `{"window": "agent"}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<RecordTarget>,
}

/// Reply to `/v1/screenshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenshotResponse {
    /// The saved PNG.
    pub path: String,
    /// Width in pixels (native resolution).
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// File size.
    pub bytes: u64,
    /// What was captured, e.g. `w3 (chromium)` or `output eDP-1`.
    #[serde(default)]
    pub target: String,
    /// A downscaled JPEG preview (at most 1280 px wide) for the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<ImagePayload>,
}

/// Reply to `/v1/record`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecordResponse {
    /// The recording running after this call (start, status).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<RecordingStatus>,
    /// The finished recording (stop; status: the last one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RecordResult>,
    /// Contact sheet: up to 6 evenly spaced frames in one JPEG (stop only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<ImagePayload>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(status: LineStatus) -> LineResult {
        LineResult {
            line: 1,
            command: "wait 1".into(),
            status,
            code: None,
            detail: String::new(),
        }
    }

    #[test]
    fn refs_parse_display_and_serde() {
        let w: WindowRef = "w12".parse().unwrap();
        assert_eq!(w.get(), 12);
        assert_eq!(w.to_string(), "w12");
        assert_eq!(serde_json::to_value(w).unwrap(), json!("w12"));
        let e: ElementRef = serde_json::from_value(json!("#7")).unwrap();
        assert_eq!(e, ElementRef::new(7).unwrap());
        for bad in [
            "w0", "w", "W1", "w01", "w10000", "w-1", "#", "7", "#1x", "# 1", "#100001",
        ] {
            assert!(
                bad.parse::<WindowRef>().is_err() && bad.parse::<ElementRef>().is_err(),
                "{bad}"
            );
        }
        assert!(serde_json::from_value::<ElementRef>(json!("#0")).is_err());
    }

    #[test]
    fn protocol_check() {
        assert!(check_protocol(PROTOCOL_VERSION).is_ok());
        let err = check_protocol(2).unwrap_err();
        assert!(err.to_string().contains("upgrade"));
        assert!(check_protocol(0).is_err());
    }

    #[test]
    fn mode_and_defaults() {
        let req: ActRequest = serde_json::from_value(json!({"lines": ["wait 10"]})).unwrap();
        assert_eq!(req.mode, Mode::Assist);
        let req: ActRequest =
            serde_json::from_value(json!({"lines": [], "mode": "dry_run"})).unwrap();
        assert_eq!(req.mode, Mode::DryRun);
        assert!(
            serde_json::from_value::<ActRequest>(json!({"lines": [], "mode": "drive"})).is_err()
        );
        assert!(serde_json::from_value::<ActRequest>(json!({"lines": [], "extra": 1})).is_err());

        let obs: ObserveRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(obs, ObserveRequest::default());
        let obs: ObserveRequest =
            serde_json::from_value(json!({"window": "w3", "image": false})).unwrap();
        assert_eq!(obs.window, WindowTarget::Window(WindowRef::new(3).unwrap()));
        assert!(!obs.image);
        assert!(serde_json::from_value::<ObserveRequest>(json!({"window": "front"})).is_err());
        assert!(
            ObserveRequest {
                max_width: 4000,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ObserveRequest {
                element_limit: Some(0),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn act_request_requires_snapshot_for_refs() {
        let mut req = ActRequest {
            lines: vec!["wait 5".into(), "press #3".into()],
            mode: Mode::Assist,
            snapshot: None,
            view: None,
        };
        assert_eq!(
            req.commands().unwrap_err(),
            ScriptError::SnapshotRequired { line: 2 }
        );
        req.snapshot = Some("s_1".into());
        assert_eq!(req.commands().unwrap().len(), 2);
        let req = ActRequest {
            lines: vec!["show agent".into()],
            mode: Mode::Assist,
            snapshot: None,
            view: None,
        };
        assert!(req.commands().is_ok());
    }

    #[test]
    fn act_view_is_optional_and_closed() {
        let req: ActRequest = serde_json::from_str(r#"{"lines": ["wait 5"]}"#).unwrap();
        assert_eq!(req.view, None);
        // Absent on the wire when unset (older daemons deny unknown fields).
        assert!(!serde_json::to_string(&req).unwrap().contains("view"));
        for (wire, want) in [("follow", View::Follow), ("background", View::Background)] {
            let req: ActRequest =
                serde_json::from_str(&format!(r#"{{"lines": ["wait 5"], "view": "{wire}"}}"#))
                    .unwrap();
            assert_eq!(req.view, Some(want));
            assert_eq!(want.to_string(), wire);
            assert!(serde_json::to_string(&req).unwrap().contains(wire));
        }
        assert!(
            serde_json::from_str::<ActRequest>(r#"{"lines": ["wait 5"], "view": "hidden"}"#)
                .is_err()
        );
    }

    #[test]
    fn aggregate_status() {
        use LineStatus::*;
        let agg = |s: &[LineStatus]| {
            ActStatus::aggregate(
                Mode::Assist,
                &s.iter().map(|&s| line(s)).collect::<Vec<_>>(),
            )
        };
        assert_eq!(agg(&[Done, Done]), ActStatus::Done);
        assert_eq!(agg(&[Done, Failed, Skipped]), ActStatus::Partial);
        assert_eq!(agg(&[Done, Skipped]), ActStatus::Partial);
        assert_eq!(agg(&[Denied, Skipped]), ActStatus::Denied);
        assert_eq!(
            agg(&[NeedsConfirmation, Skipped]),
            ActStatus::NeedsConfirmation
        );
        assert_eq!(agg(&[Failed]), ActStatus::Failed);
        assert_eq!(agg(&[Skipped, Skipped]), ActStatus::Failed);
        assert_eq!(agg(&[]), ActStatus::Failed);
        assert_eq!(
            ActStatus::aggregate(Mode::DryRun, &[line(Skipped)]),
            ActStatus::DryRun
        );
        assert_eq!(
            serde_json::to_value(ActStatus::NeedsConfirmation).unwrap(),
            json!("needs_confirmation")
        );
    }

    #[test]
    fn element_line_and_masking() {
        let mut el = Element {
            id: ElementRef::new(8).unwrap(),
            role: "password text".into(),
            name: "Password".into(),
            value: Some("hunter2".into()),
            states: vec!["editable".into()],
            bounds: Rect::new(1, 2, 3, 4),
            actions: vec![],
        };
        el.mask_sensitive();
        assert_eq!(el.value.as_deref(), Some(MASK));
        assert_eq!(
            el.to_line(),
            "#8 password-text \"Password\" editable value=\"••••\" [1,2 3x4]"
        );
        let json = serde_json::to_value(&el).unwrap();
        assert_eq!(json["id"], json!("#8"));
        assert_eq!(serde_json::from_value::<Element>(json).unwrap(), el);
    }

    #[test]
    fn snapshot_and_responses_round_trip() {
        let snap = Snapshot {
            id: "s_abc".into(),
            window: WindowRef::new(2).unwrap(),
            generation: 3,
            created_ms: 10,
            ttl_ms: 20,
            image_map: Some(ImageMap::new(Rect::new(0, 0, 100, 50), 1.5, 150, 75).unwrap()),
        };
        let v = serde_json::to_value(&snap).unwrap();
        assert_eq!(serde_json::from_value::<Snapshot>(v).unwrap(), snap);
        let status = StatusResponse {
            state: DaemonState::PromptPending,
            generation: 4,
            mode: Some(Mode::Pilot),
            since_ms: None,
            locked: false,
            daemon_version: "0.1.0".into(),
            recording: None,
        };
        // Additive: the field is absent when nothing records.
        assert!(
            serde_json::to_value(&status)
                .unwrap()
                .get("recording")
                .is_none()
        );
        let v = serde_json::to_value(&status).unwrap();
        assert_eq!(v["state"], json!("prompt_pending"));
        assert_eq!(serde_json::from_value::<StatusResponse>(v).unwrap(), status);
        let err = ErrorBody {
            code: ErrorCode::StaleSnapshot,
            message: "x".into(),
        };
        assert_eq!(
            serde_json::to_value(&err).unwrap()["code"],
            json!("stale_snapshot")
        );
    }

    #[test]
    fn record_request_wire_form_and_bounds() {
        let r: RecordRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(r.action, RecordAction::Status);
        assert!(r.validate().is_ok());
        let r: RecordRequest = serde_json::from_value(json!({
            "action": "start", "target": {"window": "w3"}, "fps": 30, "max_secs": 600
        }))
        .unwrap();
        assert_eq!(
            r.target,
            Some(RecordTarget::Window(WindowTarget::Window(
                WindowRef::new(3).unwrap()
            )))
        );
        assert!(r.validate().is_ok());
        assert_eq!((r.fps_or_default(), r.max_secs_or_default()), (30, 600));
        let r: RecordRequest =
            serde_json::from_value(json!({"action": "start", "target": {"output": "agent"}}))
                .unwrap();
        assert_eq!(r.target, Some(RecordTarget::Output(OutputTarget::Agent)));
        assert_eq!((r.fps_or_default(), r.max_secs_or_default()), (10, 60));
        let r: RecordRequest =
            serde_json::from_value(json!({"action": "start", "target": {"output": "eDP-1"}}))
                .unwrap();
        assert_eq!(
            serde_json::to_value(&r).unwrap()["target"],
            json!({"output": "eDP-1"})
        );
        for bad in [
            json!({"action": "begin"}),
            json!({"action": "start", "target": {"screen": "x"}}),
            json!({"action": "start", "target": {"window": "front"}}),
            json!({"action": "start", "target": {"output": ""}}),
            json!({"action": "start", "extra": 1}),
        ] {
            assert!(
                serde_json::from_value::<RecordRequest>(bad.clone()).is_err(),
                "{bad}"
            );
        }
        for (bad, why) in [
            (json!({"action": "start", "fps": 0}), "fps"),
            (json!({"action": "start", "fps": 31}), "fps"),
            (json!({"action": "start", "max_secs": 601}), "max_secs"),
            (json!({"action": "stop", "fps": 5}), "only go with"),
            (json!({"target": {"window": "agent"}}), "only go with"),
        ] {
            let r: RecordRequest = serde_json::from_value(bad).unwrap();
            assert!(r.validate().unwrap_err().contains(why));
        }
        let s: ScreenshotRequest = serde_json::from_value(json!({})).unwrap();
        assert_eq!(s.target, None);
        let s: ScreenshotRequest =
            serde_json::from_value(json!({"target": {"output": "eDP-1"}})).unwrap();
        assert_eq!(
            s.target,
            Some(RecordTarget::Output(OutputTarget::Named("eDP-1".into())))
        );
        assert!(serde_json::from_value::<ScreenshotRequest>(json!({"fps": 1})).is_err());
        // Additive pilot field.
        let p: PilotReport = serde_json::from_value(
            json!({"borrowed_focus": false, "restored": true, "detail": ""}),
        )
        .unwrap();
        assert_eq!(p.recording, None);
        assert_eq!(
            serde_json::to_value(ErrorCode::RecordingBusy).unwrap(),
            json!("recording_busy")
        );
    }
}
