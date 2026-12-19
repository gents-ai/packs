//! `/v1/record`: screen recordings of one window (default) or one output,
//! through the [`recorder`] crate (capture stream → frame clock → ffmpeg).
//!
//! - **One at a time.** A second start is 409 `recording_busy`; the slot is
//!   reserved before any prompt.
//! - **Policy** ([`desktop_core::policy::record_verdict`]): a deny-listed
//!   window (or an output showing one) is never recorded; an agent-workspace
//!   window records without asking; any other window and every output ask
//!   the operator with the desktop prompt (`record_outside_agent_workspace`).
//!   Refused while the session is locked. Pilot audit recordings
//!   (`GENTS_DESKTOP_RECORD_PILOT=1`) were opted into by the operator and do
//!   not prompt, but still never record a deny-listed window.
//! - **Indicator.** The orange \"gents is recording …\" notification is shown
//!   *before* the first frame is captured and replaced by a short note at the
//!   end; without it nothing is recorded.
//! - **Ends** on `action: stop`, the stop latch (`op: stop`, the stop key,
//!   `gents-desktopd stop`), the session locking, the window closing,
//!   `max_secs`, a deny-listed window appearing on a recorded output, a
//!   capture or encoder failure, and daemon shutdown. A supervisor task
//!   watches the latch, the lock and the output; every path closes ffmpeg's
//!   stdin and waits for it to finalise the file.
//! - **Logs** carry the target, the path and counters only.
//!
//! Recording never switches the operator's view: the toplevel capture works
//! for windows on workspaces nobody looks at.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use backend_wayland::{CaptureError, CaptureStream, CaptureTarget};
use desktop_backend::{
    BackendError, Compositor, ConfirmPrompt, Desktop, PromptOutcome, PromptRequest, SessionProbe,
};
use desktop_core::AgentWorkspace;
use desktop_core::policy::{self, CaptureKind, RecordSubject, Verdict, WindowMeta};
use desktop_core::protocol::{
    ErrorCode, ImagePayload, Mode, OutputTarget, RecordResult, RecordTarget, RecordTimings,
    RecordingStatus, WindowInfo, WindowTarget,
};
use desktop_core::snapshot::StopLatch;
use recorder::ffmpeg::{self, Codec, FfmpegSink, Probe};
use recorder::{EndReason, FrameSink, FrameSource, Outcome, SourceError, SourceFrame};
use tokio::sync::watch;

use crate::act::Activity;
use crate::server::ApiError;

/// Turns on audit recordings of every pilot batch (`1`/`true`/`yes`/`on`).
pub const ENV_RECORD_PILOT: &str = "GENTS_DESKTOP_RECORD_PILOT";
/// Where recordings go instead of `$XDG_VIDEOS_DIR/gents/`.
pub const ENV_VIDEOS_DIR: &str = "GENTS_DESKTOP_VIDEOS_DIR";
/// How often the supervisor checks the stop latch.
const WATCH_EVERY: Duration = Duration::from_millis(250);
/// How often it checks the lock state and a recorded output.
const PROBE_EVERY: u32 = 4;
/// How long shutdown waits for a recording to finalise.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(40);
/// Pilot audit recordings stop at the latest after this.
pub const PILOT_MAX_SECS: u32 = 600;

/// Text of the indicator for `label`.
pub fn indicator_text(label: &str) -> String {
    format!("gents is recording {label} \u{2014} SUPER+CTRL+ALT+Escape to stop")
}

/// Parses an on/off environment value (unset or empty: off).
pub fn parse_flag(v: Option<&str>) -> Result<bool, String> {
    match v.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        None | Some("" | "0" | "false" | "no" | "off") => Ok(false),
        Some("1" | "true" | "yes" | "on") => Ok(true),
        Some(o) => Err(format!("{ENV_RECORD_PILOT}={o:?}: use 1 or 0")),
    }
}

// ------------------------------------------------------------------ seams

/// What a recording captures, as the capture backend names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureSubject {
    /// A toplevel by foreign-toplevel identifier (Hyprland `stableId`).
    Toplevel(String),
    /// An output by connector name.
    Output(String),
}

/// Opens capture streams (blocking; called from `spawn_blocking`).
pub trait StreamOpener: Send + Sync + 'static {
    /// A frame source for `subject`.
    fn open(&self, subject: &CaptureSubject) -> Result<Box<dyn FrameSource>, BackendError>;
}

/// Starts encoders (blocking).
pub trait EncoderFactory: Send + Sync + 'static {
    /// What the encoder can do (cached); `Err`: recording is unavailable.
    fn probe(&self) -> Result<Probe, String>;
    /// A sink writing `codec` video of `width`×`height` at `fps` to `out`.
    fn sink(
        &self,
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        out: &Path,
    ) -> Result<Box<dyn FrameSink>, String>;
}

/// ffmpeg found on `PATH` (probed once).
#[derive(Debug, Default)]
pub struct Ffmpeg {
    probe: OnceLock<Result<Probe, String>>,
}

impl EncoderFactory for Ffmpeg {
    fn probe(&self) -> Result<Probe, String> {
        self.probe
            .get_or_init(|| {
                let path = std::env::var_os("PATH");
                let ff = ffmpeg::find_ffmpeg(path.as_deref())
                    .ok_or_else(|| "ffmpeg is not installed (not on PATH)".to_owned())?;
                ffmpeg::probe(&ff)
            })
            .clone()
    }

    fn sink(
        &self,
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        out: &Path,
    ) -> Result<Box<dyn FrameSink>, String> {
        let probe = self.probe()?;
        FfmpegSink::spawn(&probe.path, &ffmpeg::argv(codec, width, height, fps, out))
            .map(|s| Box::new(s) as Box<dyn FrameSink>)
            .map_err(|e| format!("cannot start ffmpeg: {e}"))
    }
}

/// A [`FrameSource`] over a Wayland capture stream.
struct WaylandSource(CaptureStream);

impl FrameSource for WaylandSource {
    fn next_frame(&mut self, until: Instant) -> Result<Option<SourceFrame>, SourceError> {
        match self.0.next_frame(until) {
            Ok(Some(f)) => Ok(Some(SourceFrame {
                image: f.image,
                capture: f.capture,
            })),
            Ok(None) => Ok(None),
            Err(CaptureError::Stopped) => Err(SourceError::Closed),
            Err(e) => Err(SourceError::Failed(e.to_string())),
        }
    }
}

impl StreamOpener for crate::observe::WaylandCapture {
    fn open(&self, subject: &CaptureSubject) -> Result<Box<dyn FrameSource>, BackendError> {
        let c = self.capturer().map_err(crate::observe::capture_error)?;
        let target = match subject {
            CaptureSubject::Toplevel(id) => CaptureTarget::Toplevel(id.clone()),
            CaptureSubject::Output(name) => CaptureTarget::Output(name.clone()),
        };
        let stream = c
            .stream(target, true)
            .map_err(crate::observe::capture_error)?;
        Ok(Box::new(WaylandSource(stream)))
    }
}

/// Capture and encoding backends of the recorder.
#[derive(Clone)]
pub struct RecordBackends {
    /// Capture streams.
    pub opener: Arc<dyn StreamOpener>,
    /// The encoder.
    pub encoder: Arc<dyn EncoderFactory>,
}

/// What the supervisor watches; cheap to clone.
#[derive(Clone)]
pub struct Watch {
    /// Lock state, desktop, indicator.
    pub compositor: Arc<dyn Compositor>,
    /// Lock state (logind).
    pub session: Arc<dyn SessionProbe>,
    /// The stop latch.
    pub latch: Arc<StopLatch>,
}

impl Watch {
    /// Lock state: compositor first, then the session; unknown is unlocked.
    pub async fn locked(&self) -> bool {
        let probe = async {
            match self.compositor.locked().await {
                Some(l) => Some(l),
                None => self.session.locked().await,
            }
        };
        tokio::time::timeout(Duration::from_secs(1), probe)
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }
}

/// The desktop prompt, for recordings that must ask.
pub struct PromptCtx<'a> {
    /// The prompt, if any.
    pub prompt: Option<&'a dyn ConfirmPrompt>,
    /// The single prompt slot and status bookkeeping.
    pub activity: &'a Activity,
    /// How long the operator has to answer.
    pub timeout: Duration,
    /// Wall clock.
    pub now_ms: fn() -> u64,
}

/// One start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRequest {
    /// What to record.
    pub target: RecordTarget,
    /// Frames per second.
    pub fps: u32,
    /// Auto-stop.
    pub max_secs: u32,
    /// A pilot audit recording (no prompt; ended by the pilot batch).
    pub pilot: bool,
}

/// Recorder settings read by `run`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordSettings {
    /// Directory for recordings instead of `$XDG_VIDEOS_DIR/gents/`.
    pub videos_dir: Option<PathBuf>,
    /// Record every pilot batch.
    pub pilot: bool,
}

impl RecordSettings {
    /// From `GENTS_DESKTOP_RECORD_PILOT` (and the `--videos-dir` flag).
    pub fn from_env(
        get: impl Fn(&str) -> Option<String>,
        videos_dir: Option<PathBuf>,
    ) -> Result<Self, String> {
        Ok(Self {
            videos_dir: videos_dir
                .map(|d| std::path::absolute(&d).unwrap_or(d))
                .filter(|d| !d.as_os_str().is_empty()),
            pilot: parse_flag(get(ENV_RECORD_PILOT).as_deref())?,
        })
    }
}

// ------------------------------------------------------------------ state

/// A finished recording.
#[derive(Debug, Clone, PartialEq)]
pub struct Finished {
    /// Metadata.
    pub result: RecordResult,
    /// Contact sheet.
    pub sheet: Option<ImagePayload>,
}

struct Active {
    id: u64,
    status: RecordingStatus,
    stopper: recorder::Stopper,
    done: watch::Receiver<Option<Arc<Finished>>>,
}

#[derive(Default)]
struct Slot {
    active: Option<Active>,
    starting: bool,
    last: Option<Arc<Finished>>,
    next_id: u64,
}

/// Clears `starting` when a start ends without a recording.
struct Reserve<'a>(&'a Mutex<Slot>);

impl Drop for Reserve<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).starting = false;
    }
}

/// The recorder of the daemon: at most one recording, plus the last result.
#[derive(Default)]
pub struct Recordings {
    settings: RecordSettings,
    backends: Option<RecordBackends>,
    slot: Arc<Mutex<Slot>>,
}

/// A target resolved against the live desktop (recordings and screenshots).
#[derive(Debug, Clone)]
pub(crate) struct Resolved {
    /// For people and logs, e.g. `w3 (chromium)` or `output eDP-1`.
    pub(crate) label: String,
    /// For file names, e.g. `w3-chromium`.
    pub(crate) file_label: String,
    /// What the capture backend captures.
    pub(crate) subject: CaptureSubject,
    /// The window, for window targets.
    pub(crate) window: Option<WindowInfo>,
    /// The monitor, for output targets.
    pub(crate) output: Option<String>,
    /// The policy verdict.
    pub(crate) verdict: Verdict,
}

impl Resolved {
    /// What the desktop prompt shows for `line`.
    pub(crate) fn prompt(&self, line: String) -> PromptRequest {
        PromptRequest {
            line,
            window_class: self.window.as_ref().map(|w| w.class.clone()),
            window_title: self.window.as_ref().map(|w| w.title.clone()),
            target: self
                .output
                .as_ref()
                .map(|o| format!("the whole screen {o}")),
            details: Vec::new(),
            reason: String::new(),
        }
    }
}

/// Words for one kind of capture in replies and logs.
const fn words(kind: CaptureKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        // (noun, past participle, verb phrase)
        CaptureKind::Recording => ("recording", "recorded", "record it"),
        CaptureKind::Screenshot => ("screenshot", "captured", "take it"),
    }
}

pub(crate) fn err(status: StatusCode, code: ErrorCode, msg: impl Into<String>) -> ApiError {
    ApiError::new(status, code, msg)
}

/// The monitor showing the agent workspace.
pub fn agent_monitor(d: &Desktop, agent: &AgentWorkspace) -> Option<String> {
    d.workspaces
        .iter()
        .find(|w| agent.is(&w.name) && w.visible)
        .map(|w| w.monitor.clone())
        .or_else(|| {
            d.monitors
                .iter()
                .find(|m| agent.is(&m.active_workspace))
                .map(|m| m.name.clone())
        })
}

/// Whether a deny-listed window is in view on monitor `name`.
pub fn denied_window_on(d: &Desktop, name: &str) -> bool {
    d.windows.iter().any(|w| {
        w.monitor == name && policy::is_denied_class(&w.class) && crate::view::in_view(d, w)
    })
}

/// Resolves `target` on the live desktop and applies the policy for `kind`.
pub(crate) fn resolve(
    d: &Desktop,
    target: &RecordTarget,
    agent: &AgentWorkspace,
    kind: CaptureKind,
) -> Result<Resolved, ApiError> {
    match target {
        RecordTarget::Window(t) => {
            let w = crate::observe::pick_window(&d.windows, *t, agent)?;
            let verdict = policy::capture_verdict(
                kind,
                RecordSubject::Window(WindowMeta {
                    class: &w.class,
                    title: &w.title,
                    workspace: &w.workspace,
                }),
                &agent.json_name(),
            );
            let tid = w.toplevel_id.clone().ok_or_else(|| {
                err(
                    StatusCode::NOT_IMPLEMENTED,
                    ErrorCode::NotImplemented,
                    format!("{} has no toplevel id to capture", w.id),
                )
            })?;
            Ok(Resolved {
                label: format!("{} ({})", w.id, w.class),
                file_label: format!("{}-{}", w.id, w.class),
                subject: CaptureSubject::Toplevel(tid),
                window: Some(w),
                output: None,
                verdict,
            })
        }
        RecordTarget::Output(o) => {
            let name = match o {
                OutputTarget::Agent => agent_monitor(d, agent).ok_or_else(|| {
                    err(
                        StatusCode::CONFLICT,
                        ErrorCode::NotFound,
                        format!(
                            "the agent workspace {agent} is not in view on any monitor; name a monitor (op=windows lists them)"
                        ),
                    )
                })?,
                OutputTarget::Named(n) => d
                    .monitors
                    .iter()
                    .find(|m| &m.name == n)
                    .map(|m| m.name.clone())
                    .ok_or_else(|| {
                        err(
                            StatusCode::NOT_FOUND,
                            ErrorCode::NotFound,
                            format!("no monitor named {n:?}; op=windows lists them"),
                        )
                    })?,
            };
            let verdict = policy::capture_verdict(
                kind,
                RecordSubject::Output {
                    denied_window_visible: denied_window_on(d, &name),
                },
                &agent.json_name(),
            );
            Ok(Resolved {
                label: format!("output {name}"),
                file_label: name.clone(),
                subject: CaptureSubject::Output(name.clone()),
                window: None,
                output: Some(name),
                verdict,
            })
        }
    }
}

/// Applies a capture verdict: refuses while locked, refuses denies, asks the
/// operator for confirms (`prompt: None` = no prompt can be shown).
pub async fn authorize(
    kind: CaptureKind,
    verdict: Verdict,
    locked: bool,
    prompt: Option<&PromptCtx<'_>>,
    req: &PromptRequest,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), ApiError> {
    if locked {
        return Err(err(
            StatusCode::CONFLICT,
            ErrorCode::Locked,
            format!(
                "the session is locked; nothing is {} while it is",
                words(kind).1
            ),
        ));
    }
    let reason = match verdict {
        Verdict::Allow => return Ok(()),
        Verdict::Deny { reason } => {
            return Err(err(
                StatusCode::FORBIDDEN,
                ErrorCode::Denied,
                format!(
                    "{}: {}; never {}",
                    reason.code(),
                    reason.message(),
                    words(kind).1
                ),
            ));
        }
        Verdict::Confirm { reason } => reason,
    };
    let unavailable = |m: String| {
        err(
            StatusCode::CONFLICT,
            ErrorCode::NeedsConfirmation,
            format!(
                "prompt_unavailable: {m}; ask the operator to {} themselves",
                words(kind).2
            ),
        )
    };
    let Some(ctx) = prompt else {
        return Err(unavailable("no desktop prompt to confirm this".into()));
    };
    let Some(p) = ctx.prompt else {
        return Err(unavailable(
            "no prompt available (no notification service)".into(),
        ));
    };
    let Some(_slot) = ctx.activity.try_prompt((ctx.now_ms)()) else {
        return Err(err(
            StatusCode::CONFLICT,
            ErrorCode::PromptPending,
            "another confirmation prompt is waiting for the operator; try again after it is answered",
        ));
    };
    let _busy = ctx.activity.begin(Mode::Assist, (ctx.now_ms)());
    let req = PromptRequest {
        reason: format!("{}: {}", reason.code(), reason.message()),
        ..req.clone()
    };
    let outcome = p.confirm(&req, ctx.timeout, cancelled).await;
    tracing::info!(?outcome, kind = words(kind).0, "capture confirmation");
    match outcome {
        PromptOutcome::Allow => Ok(()),
        PromptOutcome::Deny | PromptOutcome::Closed => Err(err(
            StatusCode::FORBIDDEN,
            ErrorCode::Denied,
            format!(
                "denied_by_operator: the operator denied this {}",
                words(kind).0
            ),
        )),
        PromptOutcome::Cancelled => Err(err(
            StatusCode::CONFLICT,
            ErrorCode::Denied,
            "stopped: stop was called while the prompt was up",
        )),
        PromptOutcome::Timeout => Err(err(
            StatusCode::CONFLICT,
            ErrorCode::NeedsConfirmation,
            format!(
                "prompt_timeout: the operator did not answer within {} s; tell them and try again if they want it",
                ctx.timeout.as_secs()
            ),
        )),
        PromptOutcome::Unavailable(m) => Err(unavailable(m)),
    }
}

impl Recordings {
    /// A recorder over `backends` (`None`: recording is unavailable).
    pub fn new(settings: RecordSettings, backends: Option<RecordBackends>) -> Self {
        Self {
            settings,
            backends,
            slot: Arc::default(),
        }
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether pilot batches are recorded.
    pub fn pilot_enabled(&self) -> bool {
        self.settings.pilot && self.backends.is_some()
    }

    /// The running recording.
    pub fn status(&self) -> Option<RecordingStatus> {
        self.slot().active.as_ref().map(|a| a.status.clone())
    }

    /// The last finished recording.
    pub fn last(&self) -> Option<Arc<Finished>> {
        self.slot().last.clone()
    }

    /// Where recordings go.
    pub fn dir(&self) -> Option<PathBuf> {
        recorder::paths::recordings_dir(self.settings.videos_dir.as_deref())
    }

    /// Asks the running recording to end without waiting.
    pub fn signal(&self, reason: EndReason) -> bool {
        match &self.slot().active {
            Some(a) => {
                a.stopper.stop(reason);
                true
            }
            None => false,
        }
    }

    /// Stops the running recording and waits until the file is finalised;
    /// without one, returns the last finished recording.
    pub async fn stop(&self, reason: EndReason) -> Option<Arc<Finished>> {
        self.stop_where(reason, |_| true).await
    }

    /// Stops recording `id` (a pilot's own) if it is still running; returns
    /// its result either way when it is the last one.
    pub async fn stop_id(&self, id: u64, reason: EndReason) -> Option<Arc<Finished>> {
        self.stop_where(reason, |a| a == id).await
    }

    async fn stop_where(
        &self,
        reason: EndReason,
        matches: impl Fn(u64) -> bool,
    ) -> Option<Arc<Finished>> {
        let rx = {
            let s = self.slot();
            match &s.active {
                Some(a) if matches(a.id) => {
                    a.stopper.stop(reason);
                    Some(a.done.clone())
                }
                _ => None,
            }
        };
        match rx {
            Some(mut rx) => rx
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|v| v.clone()),
            None => self.last(),
        }
    }

    /// Daemon shutdown: stops and finalises a running recording.
    pub async fn shutdown(&self) {
        if self.status().is_some() {
            tracing::info!("finalising the running recording before shutdown");
            let _ = tokio::time::timeout(SHUTDOWN_WAIT, self.stop(EndReason::Shutdown)).await;
        }
    }

    /// Doctor line: ffmpeg, the encoder and where files go.
    pub async fn doctor(&self) -> desktop_core::protocol::DoctorCheck {
        use desktop_core::protocol::CheckStatus;
        let Some(b) = self.backends.clone() else {
            return desktop_backend::check(
                "recording",
                CheckStatus::Skipped,
                "no capture backend in this daemon",
            );
        };
        let probe = tokio::task::spawn_blocking(move || b.encoder.probe())
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        let dir = self
            .dir()
            .map_or_else(|| "(no home directory)".into(), |d| d.display().to_string());
        let pilot = if self.settings.pilot {
            format!("pilot batches are recorded ({ENV_RECORD_PILOT}=1)")
        } else {
            format!("pilot batches are not recorded ({ENV_RECORD_PILOT}=1 turns that on)")
        };
        const HINT: &str = "install ffmpeg with libx264 (Arch: pacman -S ffmpeg; Debian/Ubuntu: apt install ffmpeg; Fedora: ffmpeg from RPM Fusion)";
        match probe {
            Ok(p) => {
                let v = p.version.as_deref().unwrap_or("?");
                match p.codec {
                    Some(c @ Codec::H264) => desktop_backend::check(
                        "recording",
                        CheckStatus::Ok,
                        format!(
                            "ffmpeg {v} ({}): {} → .{}; recordings go to {dir}; {pilot}",
                            p.path.display(),
                            c.encoder(),
                            c.extension()
                        ),
                    ),
                    Some(c) => desktop_backend::check(
                        "recording",
                        CheckStatus::Warn,
                        format!(
                            "ffmpeg {v} ({}) has no libx264: recordings use {} → .{}; recordings go to {dir}; {pilot}",
                            p.path.display(),
                            c.encoder(),
                            c.extension()
                        ),
                    ),
                    None => desktop_backend::check(
                        "recording",
                        CheckStatus::Warn,
                        format!(
                            "ffmpeg {v} ({}) has neither libx264 nor libvpx-vp9, so recording is unavailable; {HINT}",
                            p.path.display()
                        ),
                    ),
                }
            }
            Err(e) => desktop_backend::check(
                "recording",
                CheckStatus::Warn,
                format!("{e}, so recording is unavailable; {HINT}"),
            ),
        }
    }

    /// Starts a recording (see the module docs). Returns its status and id.
    pub async fn start(
        &self,
        watch: &Watch,
        prompt: Option<&PromptCtx<'_>>,
        agent: &AgentWorkspace,
        req: StartRequest,
    ) -> Result<(u64, RecordingStatus), ApiError> {
        let backends = self.backends.clone().ok_or_else(|| {
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Unavailable,
                "recording is not available in this daemon (no capture backend)",
            )
        })?;
        {
            let mut s = self.slot();
            if let Some(a) = &s.active {
                return Err(err(
                    StatusCode::CONFLICT,
                    ErrorCode::RecordingBusy,
                    format!(
                        "already recording {} into {}; stop it first (one recording at a time)",
                        a.status.target, a.status.path
                    ),
                ));
            }
            if s.starting {
                return Err(err(
                    StatusCode::CONFLICT,
                    ErrorCode::RecordingBusy,
                    "another recording is starting",
                ));
            }
            s.starting = true;
        }
        let _reserve = Reserve(&self.slot);
        let generation = watch.latch.current();
        let stopped = || watch.latch.current() != generation;

        let desktop = watch.compositor.desktop().await?;
        let mut r = resolve(&desktop, &req.target, agent, CaptureKind::Recording)?;
        if req.pilot && matches!(r.verdict, Verdict::Confirm { .. }) {
            // The operator opted into pilot audit recordings.
            r.verdict = Verdict::Allow;
        }
        let what = r.prompt(format!(
            "record {} at {} fps for up to {} s",
            r.label, req.fps, req.max_secs
        ));
        authorize(
            CaptureKind::Recording,
            r.verdict,
            watch.locked().await,
            prompt,
            &what,
            &stopped,
        )
        .await?;
        if stopped() {
            return Err(err(
                StatusCode::CONFLICT,
                ErrorCode::Denied,
                "stopped: stop was called before the recording started",
            ));
        }
        if watch.locked().await {
            return Err(err(
                StatusCode::CONFLICT,
                ErrorCode::Locked,
                "the session is locked; nothing is recorded while it is",
            ));
        }

        let enc = backends.encoder.clone();
        let probe = tokio::task::spawn_blocking(move || enc.probe())
            .await
            .map_err(|e| {
                err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Internal,
                    e.to_string(),
                )
            })?
            .map_err(|e| {
                err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    ErrorCode::Unavailable,
                    format!("cannot record: {e}; install ffmpeg (op=doctor has the details)"),
                )
            })?;
        let codec = probe.codec.ok_or_else(|| {
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Unavailable,
                "cannot record: ffmpeg has neither libx264 nor libvpx-vp9",
            )
        })?;
        let internal = |m: String| err(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, m);
        let dir = self
            .dir()
            .ok_or_else(|| internal("no videos directory (HOME is not set)".into()))?;
        recorder::paths::ensure_dir(&dir)
            .map_err(|e| internal(format!("cannot create {}: {e}", dir.display())))?;
        let name = recorder::paths::file_name(
            &recorder::paths::local_stamp(),
            &r.file_label,
            codec.extension(),
        );
        let (path, file) = recorder::paths::create_file(&dir, &name)
            .map_err(|e| internal(format!("cannot create a file in {}: {e}", dir.display())))?;
        drop(file);

        let text = indicator_text(&r.label);
        let indicator_for = Duration::from_secs(u64::from(req.max_secs) + 30);
        if let Err(e) = watch.compositor.show_recording(&text, indicator_for).await {
            let _ = std::fs::remove_file(&path);
            return Err(err(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Unavailable,
                format!("the recording indicator could not be shown ({e}); nothing was recorded"),
            ));
        }

        let settings = recorder::Settings {
            fps: req.fps,
            max_duration: Duration::from_secs(u64::from(req.max_secs)),
            ..recorder::Settings::default()
        };
        let (subject, out, fps) = (r.subject.clone(), path.clone(), req.fps);
        let started = tokio::task::spawn_blocking(move || {
            let source = backends.opener.open(&subject).map_err(|e| e.to_string())?;
            let enc = backends.encoder;
            let sink: recorder::SinkFactory =
                Box::new(move |w, h| enc.sink(codec, w, h, fps, &out));
            recorder::start(source, sink, settings).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| internal(e.to_string()))
        .and_then(|res| {
            res.map_err(|e| {
                err(
                    StatusCode::BAD_GATEWAY,
                    ErrorCode::Unavailable,
                    format!("cannot record {}: {e}", r.label),
                )
            })
        });
        let rec = match started {
            Ok(rec) => rec,
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                let _ = watch
                    .compositor
                    .end_recording(&text, "gents did not start recording")
                    .await;
                return Err(e);
            }
        };

        let status = RecordingStatus {
            target: r.label.clone(),
            since_ms: crate::server::now_ms(),
            path: path.display().to_string(),
            fps: req.fps,
            max_secs: req.max_secs,
            pilot: req.pilot,
        };
        let (tx, rx) = watch::channel(None);
        let id = {
            let mut s = self.slot();
            s.next_id += 1;
            let id = s.next_id;
            s.active = Some(Active {
                id,
                status: status.clone(),
                stopper: rec.stopper(),
                done: rx,
            });
            id
        };
        tracing::info!(
            target = %r.label,
            path = %path.display(),
            fps = req.fps,
            max_secs = req.max_secs,
            width = rec.width(),
            height = rec.height(),
            pilot = req.pilot,
            "recording started"
        );
        tokio::spawn(supervise(Supervised {
            rec,
            watch: watch.clone(),
            generation,
            output: r.output,
            slot: Arc::clone(&self.slot),
            done: tx,
            text,
            label: r.label,
            path,
            codec,
            fps: req.fps,
        }));
        Ok((id, status))
    }
}

struct Supervised {
    rec: recorder::Recording,
    watch: Watch,
    generation: u64,
    output: Option<String>,
    slot: Arc<Mutex<Slot>>,
    done: watch::Sender<Option<Arc<Finished>>>,
    text: String,
    label: String,
    path: PathBuf,
    codec: Codec,
    fps: u32,
}

/// Watches the latch, the lock and a recorded output until the recording
/// ends, then ends the indicator and publishes the result.
async fn supervise(s: Supervised) {
    let stopper = s.rec.stopper();
    let mut signalled = false;
    let mut n = 0u32;
    while !s.rec.is_finished() {
        if !signalled {
            let reason = if s.watch.latch.current() != s.generation {
                Some(EndReason::Stopped)
            } else if n.is_multiple_of(PROBE_EVERY) {
                if s.watch.locked().await {
                    Some(EndReason::Locked)
                } else if let Some(o) = &s.output
                    && let Ok(d) = s.watch.compositor.desktop().await
                    && denied_window_on(&d, o)
                {
                    Some(EndReason::DeniedWindow)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(r) = reason {
                stopper.stop(r);
                signalled = true;
            }
        }
        n = n.wrapping_add(1);
        tokio::time::sleep(WATCH_EVERY).await;
    }
    let rec = s.rec;
    let outcome = tokio::task::spawn_blocking(move || rec.wait()).await.ok();
    let file = s
        .path
        .file_name()
        .map_or_else(String::new, |f| f.to_string_lossy().into_owned());
    if let Err(e) = s
        .watch
        .compositor
        .end_recording(&s.text, &format!("gents stopped recording: {file}"))
        .await
    {
        tracing::warn!("ending the recording indicator: {e}");
    }
    let finished = Arc::new(finished(&s.label, &s.path, s.codec, s.fps, outcome));
    let r = &finished.result;
    tracing::info!(
        target = %r.target,
        path = %r.path,
        frames = r.frames,
        dropped = r.dropped,
        duration_ms = r.duration_ms,
        size_bytes = r.size_bytes,
        ended_by = %r.ended_by,
        "recording ended"
    );
    {
        let mut slot = s.slot.lock().unwrap_or_else(|e| e.into_inner());
        slot.active = None;
        slot.last = Some(Arc::clone(&finished));
    }
    let _ = s.done.send(Some(finished));
}

fn finished(label: &str, path: &Path, codec: Codec, fps: u32, o: Option<Outcome>) -> Finished {
    let size_bytes = std::fs::metadata(path).map_or(0, |m| m.len());
    let Some(o) = o else {
        return Finished {
            result: RecordResult {
                target: label.to_owned(),
                path: path.display().to_string(),
                duration_ms: 0,
                frames: 0,
                dropped: 0,
                width: 0,
                height: 0,
                codec: codec.name().to_owned(),
                ended_by: EndReason::CaptureFailed.code().to_owned(),
                size_bytes,
                fps,
                timings: RecordTimings::default(),
                sheet_ms: Vec::new(),
                error: Some("the recording task failed".into()),
            },
            sheet: None,
        };
    };
    let st = o.stats;
    Finished {
        result: RecordResult {
            target: label.to_owned(),
            path: path.display().to_string(),
            duration_ms: u64::try_from(o.duration.as_millis()).unwrap_or(u64::MAX),
            frames: o.frames,
            dropped: o.dropped,
            width: o.width,
            height: o.height,
            codec: codec.name().to_owned(),
            ended_by: o.ended_by.code().to_owned(),
            size_bytes,
            fps,
            timings: RecordTimings {
                capture_avg_ms: round2(st.capture.avg_ms()),
                capture_max_ms: round2(st.capture.max_ms()),
                render_avg_ms: round2(st.render.avg_ms()),
                write_avg_ms: round2(st.write.avg_ms()),
                write_max_ms: round2(st.write.max_ms()),
                fresh_frames: o.fresh,
            },
            sheet_ms: o
                .sheet
                .as_ref()
                .map(|s| s.frames_ms.clone())
                .unwrap_or_default(),
            error: o.error,
        },
        sheet: o.sheet.map(|s| ImagePayload {
            mime: "image/jpeg".into(),
            width: s.width,
            height: s.height,
            data_base64: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                &s.jpeg,
            ),
        }),
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// The window a pilot batch will drive, for its audit recording: the
/// snapshot's window, else the first line's window, else the focused one.
pub fn pilot_target(
    snapshot_address: Option<&str>,
    first_window: Option<desktop_core::WindowRef>,
    d: &Desktop,
) -> Option<WindowTarget> {
    snapshot_address
        .and_then(|a| d.windows.iter().find(|w| w.address == a))
        .map(|w| WindowTarget::Window(w.id))
        .or_else(|| {
            first_window
                .filter(|r| d.windows.iter().any(|w| w.id == *r))
                .map(WindowTarget::Window)
        })
        .or_else(|| {
            d.windows
                .iter()
                .any(|w| w.focused)
                .then_some(WindowTarget::Focused)
        })
}

#[cfg(test)]
pub(crate) mod tests;
