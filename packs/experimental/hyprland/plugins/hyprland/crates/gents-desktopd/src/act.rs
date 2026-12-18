//! `/v1/act` (design §3, §5, §6): runs 1–32 command lines in `assist`,
//! `dry_run` or `pilot` mode. Pilot input (virtual keyboard and pointer, the
//! lease, borrow focus, takeover detection and the restore guard) lives in
//! [`pilot`].
//!
//! Per call:
//! 1. Parse every line first (all or nothing).
//! 2. Resolve the snapshot (needed for `#N`) against the store and the stop
//!    latch; unknown, expired or stopped is a 409 `stale_snapshot`.
//! 3. Take the stop generation and, before **every** line, check it is still
//!    current and the deadline (60 s, prompt waits excluded) has not passed.
//!
//! Per line: mode table → policy ([`policy::evaluate`] with the live window,
//! the snapshot element, compositor binds and `.desktop` resolution) → hard
//! deny, else re-verify the target (live element identity vs the snapshot,
//! live window address and pid) → confirm via the desktop prompt → verify
//! again → execute. `#N` resolves only through the daemon's stored snapshot.
//! In assist and pilot, the first line that does not complete stops the batch
//! (the rest are `skipped: not_reached`, or carry the abort code: `stopped`,
//! `deadline`, `operator_took_over`, `focus_lost`); a dry run reports every
//! line.

mod pilot;

use std::panic::AssertUnwindSafe;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use desktop_backend::{
    Accessibility, BackendError, Compositor, ConfirmPrompt, Desktop, ElementAction, PilotInput,
    PromptOutcome, PromptRequest, SessionProbe, WindowEvent,
};
use desktop_core::grammar::{Chord, Command, Destination, WaitFor, mode_allows};
use desktop_core::policy::{self, Context, ElementMeta, Reason, Verdict, WindowMeta, text_hazard};
use desktop_core::protocol::{
    ActRequest, ActResponse, ActStatus, DaemonState, Element, ErrorCode, LineResult, LineStatus,
    Mode, WindowInfo, codes,
};
use desktop_core::snapshot::{StopLatch, StoredSnapshot, verify_target};
use desktop_core::{AGENT_WORKSPACE, ElementRef};
use futures_util::FutureExt;

use crate::apps::{Apps, DesktopEntry, exec_argv, program_name};
use crate::observe::Snapshots;
use crate::server::ApiError;

/// How long `launch` keeps following events after a window of the app
/// landed in the agent workspace.
const LANDED_GRACE: Duration = Duration::from_millis(1500);

/// Name of the agent special workspace without `special:`.
const AGENT_SPECIAL_NAME: &str = "gents";

/// Timing knobs (tests shrink them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActConfig {
    /// Budget for the whole batch, prompt waits excluded.
    pub deadline: Duration,
    /// How long a confirmation prompt waits for the operator.
    pub prompt_timeout: Duration,
    /// How long `launch` follows new windows.
    pub launch_watch: Duration,
    /// Poll interval for `wait for …` and stop checks inside waits.
    pub poll: Duration,
    /// Upper bound of one `wait for …`.
    pub max_wait_for: Duration,
    /// Pilot: how long a borrowed focus (or an element's `grab_focus`) may take to land.
    pub focus_settle: Duration,
}

impl Default for ActConfig {
    fn default() -> Self {
        Self {
            deadline: Duration::from_millis(u64::from(desktop_core::grammar::ACT_DEADLINE_MS)),
            prompt_timeout: Duration::from_secs(60),
            launch_watch: Duration::from_secs(8),
            poll: Duration::from_millis(100),
            max_wait_for: Duration::from_millis(u64::from(desktop_core::grammar::MAX_WAIT_MS)),
            focus_settle: Duration::from_millis(800),
        }
    }
}

// ------------------------------------------------------------------ activity

#[derive(Debug, Default)]
struct ActivityInner {
    acts: Vec<(u64, Mode, u64)>,
    next: u64,
    prompt_since: Option<u64>,
    /// The pilot lease: `(token, since)`.
    pilot: Option<(u64, u64)>,
}

/// In-flight `act` calls and the prompt, for `/v1/status` and `/v1/stop`.
#[derive(Debug, Default)]
pub struct Activity {
    inner: Mutex<ActivityInner>,
    prompt: tokio::sync::Mutex<()>,
}

/// Removes its `act` from [`Activity`] when dropped (also on cancellation).
pub struct ActGuard<'a> {
    activity: &'a Activity,
    token: u64,
}

impl Drop for ActGuard<'_> {
    fn drop(&mut self) {
        self.activity
            .lock()
            .acts
            .retain(|(t, _, _)| *t != self.token);
    }
}

/// The exclusive pilot lease; released when dropped.
pub struct PilotSlot<'a> {
    activity: &'a Activity,
    token: u64,
}

impl Drop for PilotSlot<'_> {
    fn drop(&mut self) {
        let mut g = self.activity.lock();
        if g.pilot.is_some_and(|(t, _)| t == self.token) {
            g.pilot = None;
        }
    }
}

struct PromptGuard<'a> {
    activity: &'a Activity,
    _held: tokio::sync::MutexGuard<'a, ()>,
}

impl Drop for PromptGuard<'_> {
    fn drop(&mut self) {
        self.activity.lock().prompt_since = None;
    }
}

impl Activity {
    fn lock(&self) -> std::sync::MutexGuard<'_, ActivityInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers an `act` call.
    pub fn begin(&self, mode: Mode, now_ms: u64) -> ActGuard<'_> {
        let mut g = self.lock();
        g.next += 1;
        let token = g.next;
        g.acts.push((token, mode, now_ms));
        ActGuard {
            activity: self,
            token,
        }
    }

    /// Whether an `act` call is running.
    pub fn in_flight(&self) -> bool {
        !self.lock().acts.is_empty()
    }

    /// `(state, mode, since)`; `None` when idle. A held pilot lease reports
    /// `pilot` (unless a prompt is pending, which wins).
    pub fn status(&self) -> Option<(DaemonState, Mode, u64)> {
        let g = self.lock();
        let (_, mode, since) = *g.acts.last()?;
        Some(match (g.prompt_since, g.pilot) {
            (Some(p), Some(_)) => (DaemonState::PromptPending, Mode::Pilot, p),
            (Some(p), None) => (DaemonState::PromptPending, mode, p),
            (None, Some((_, since))) => (DaemonState::Pilot, Mode::Pilot, since),
            (None, None) => (DaemonState::Acting, mode, since),
        })
    }

    /// Takes the exclusive pilot lease; `None` while another act holds it.
    pub fn try_pilot(&self, now_ms: u64) -> Option<PilotSlot<'_>> {
        let mut g = self.lock();
        if g.pilot.is_some() {
            return None;
        }
        g.next += 1;
        let token = g.next;
        g.pilot = Some((token, now_ms));
        Some(PilotSlot {
            activity: self,
            token,
        })
    }

    /// Whether a confirmation prompt is waiting for the operator.
    pub fn prompt_pending(&self) -> bool {
        self.lock().prompt_since.is_some()
    }

    /// The single prompt slot; `None` while another prompt is up.
    fn try_prompt(&self, now_ms: u64) -> Option<PromptGuard<'_>> {
        let held = self.prompt.try_lock().ok()?;
        self.lock().prompt_since = Some(now_ms);
        Some(PromptGuard {
            activity: self,
            _held: held,
        })
    }
}

// ------------------------------------------------------------------ deps

/// Everything `act` needs.
pub struct ActDeps<'a> {
    /// Window management.
    pub compositor: &'a dyn Compositor,
    /// Accessibility, if available.
    pub a11y: Option<&'a dyn Accessibility>,
    /// Confirmation prompt, if available.
    pub prompt: Option<&'a dyn ConfirmPrompt>,
    /// Virtual input for pilot mode, if available.
    pub input: Option<&'a dyn PilotInput>,
    /// Session probe (logind lock state), if available.
    pub session: Option<&'a dyn SessionProbe>,
    /// Snapshot store.
    pub snapshots: &'a Snapshots,
    /// Stop latch.
    pub latch: &'a StopLatch,
    /// Status bookkeeping.
    pub activity: &'a Activity,
    /// Installed applications.
    pub apps: &'a Apps,
    /// Timing.
    pub config: ActConfig,
    /// Wall clock (ms since the epoch).
    pub now_ms: fn() -> u64,
}

fn bad_request(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, msg)
}

/// Codes that end a batch and are repeated on every line after it.
const ABORT_CODES: &[&str] = &[
    codes::STOPPED,
    codes::DEADLINE,
    codes::OPERATOR_TOOK_OVER,
    codes::FOCUS_LOST,
];

/// Runs one `act` request. The caller has already refused a locked session.
///
/// A pilot request holds the exclusive pilot lease for the whole batch. Its
/// guard (release input, restore focus and the agent workspace, end the
/// indicator) runs after the lines on every exit path: success, a failed
/// line, stop, takeover, and a panic inside a line (caught here and turned
/// into a 500 after the guard ran).
pub async fn act(deps: &ActDeps<'_>, req: &ActRequest) -> Result<ActResponse, ApiError> {
    let cmds = req.commands().map_err(|e| bad_request(e.to_string()))?;
    // In pilot (and a dry run, which predicts pilot for these lines), `type`
    // and `key` without `to` go to the snapshot's window when one is given,
    // so the snapshot must be valid for them too.
    let pilot_targets = matches!(req.mode, Mode::Pilot | Mode::DryRun)
        && cmds
            .iter()
            .any(|c| matches!(c, Command::Type(_) | Command::Key { to: None, .. }));
    let needs = cmds.iter().any(Command::needs_snapshot) || pilot_targets;
    let snapshot = match (&req.snapshot, needs) {
        (Some(id), true) => Some(
            deps.snapshots
                .with(|s| s.get(id, (deps.now_ms)(), deps.latch.current()).cloned())
                .map_err(|e| {
                    ApiError::new(
                        StatusCode::CONFLICT,
                        ErrorCode::StaleSnapshot,
                        e.to_string(),
                    )
                })?,
        ),
        _ => None,
    };
    let _guard = deps.activity.begin(req.mode, (deps.now_ms)());
    let slot = if req.mode == Mode::Pilot {
        Some(deps.activity.try_pilot((deps.now_ms)()).ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::PilotBusy,
                "another pilot act is driving the desktop; wait for it to finish or call stop",
            )
        })?)
    } else {
        None
    };
    let started = deps.latch.begin();
    let mut run = Run {
        deps,
        mode: req.mode,
        snapshot,
        started,
        deadline: Instant::now() + deps.config.deadline,
        binds: None,
        pilot: None,
    };
    if slot.is_some() {
        run.pilot = Some(pilot::Pilot::start(deps).await);
    }
    let outcome = AssertUnwindSafe(run.lines(&cmds)).catch_unwind().await;
    let report = match run.pilot.take() {
        Some(p) => {
            let ended_by = match &outcome {
                Ok(results) => results
                    .iter()
                    .filter_map(|r| r.code.as_deref())
                    .find(|c| ABORT_CODES.contains(c) || *c == codes::LOCKED)
                    .map(str::to_owned),
                Err(_) => Some("internal_error".to_owned()),
            };
            Some(p.finish(deps, ended_by).await)
        }
        None => None,
    };
    drop(slot);
    let Ok(results) = outcome else {
        tracing::error!("act panicked; input was released and focus restored");
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "the act engine failed unexpectedly; input was released and the desktop restored",
        ));
    };
    Ok(ActResponse {
        status: ActStatus::aggregate(req.mode, &results),
        mode: req.mode,
        generation: started,
        snapshot: req.snapshot.clone(),
        results,
        pilot: report,
    })
}

impl Run<'_, '_> {
    async fn lines(&mut self, cmds: &[Command]) -> Vec<LineResult> {
        let deps = self.deps;
        let mut results = Vec::with_capacity(cmds.len());
        let mut halted: Option<(&'static str, String)> = None;
        for (i, cmd) in cmds.iter().enumerate() {
            let n = u32::try_from(i + 1).unwrap_or(u32::MAX);
            let skip = |code: &str, detail: String| LineResult {
                line: n,
                command: cmd.to_string(),
                status: LineStatus::Skipped,
                code: Some(code.to_owned()),
                detail,
            };
            if let Some((code, why)) = &halted {
                results.push(skip(code, why.clone()));
                continue;
            }
            if deps.latch.still_current(self.started).is_err() {
                let why = "stop was called; nothing more runs".to_owned();
                results.push(skip(codes::STOPPED, why.clone()));
                halted = Some((codes::STOPPED, why));
                continue;
            }
            if Instant::now() >= self.deadline {
                let why = format!(
                    "the {} s act deadline passed",
                    deps.config.deadline.as_secs_f32()
                );
                results.push(skip(codes::DEADLINE, why.clone()));
                halted = Some((codes::DEADLINE, why));
                continue;
            }
            let out = self.line(cmd).await;
            let r = LineResult {
                line: n,
                command: cmd.to_string(),
                status: out.status,
                code: out.code.map(str::to_owned),
                detail: out.detail,
            };
            // The verb only: entered text (`set`, `type`) never reaches the log.
            tracing::info!(line = n, verb = cmd.verb(), status = ?r.status, code = r.code.as_deref().unwrap_or("-"), "act");
            if self.mode != Mode::DryRun && r.status != LineStatus::Done {
                let pilot_abort = self.mode == Mode::Pilot
                    && r.status == LineStatus::Skipped
                    && matches!(out.code, Some(codes::LOCKED | codes::PROMPT_PENDING));
                halted = Some(match out.code {
                    Some(c) if ABORT_CODES.contains(&c) || pilot_abort => {
                        (c, format!("line {n} ended the batch: {c}"))
                    }
                    _ => (codes::NOT_REACHED, format!("line {n} did not complete")),
                });
            }
            results.push(r);
        }
        results
    }
}

// ------------------------------------------------------------------ one line

#[derive(Debug)]
struct Out {
    status: LineStatus,
    code: Option<&'static str>,
    detail: String,
}

impl Out {
    fn new(status: LineStatus, code: Option<&'static str>, detail: impl Into<String>) -> Self {
        Self {
            status,
            code,
            detail: detail.into(),
        }
    }
    fn done(detail: impl Into<String>) -> Self {
        Self::new(LineStatus::Done, None, detail)
    }
    fn failed(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(LineStatus::Failed, Some(code), detail)
    }
    fn skipped(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(LineStatus::Skipped, Some(code), detail)
    }
    fn denied(reason: Reason) -> Self {
        Self::new(LineStatus::Denied, Some(reason.code()), reason.message())
    }
}

fn backend_out(e: &BackendError, what: &str) -> Out {
    match e {
        BackendError::Unsupported(iface) => Out::failed(
            codes::NEEDS_PILOT,
            format!(
                "{what}: the element has no {iface} interface, so this cannot be done in the background; it needs pilot input (keyboard focus): run it again with mode \"pilot\""
            ),
        ),
        BackendError::Unreachable(m) => {
            Out::failed(codes::UNREACHABLE_TEXT, format!("{what}: {m}"))
        }
        BackendError::NotFound(m) => Out::failed(
            codes::STALE_SNAPSHOT,
            format!("{what}: {m}; call observe again"),
        ),
        e => Out::failed(codes::BACKEND_ERROR, format!("{what}: {e}")),
    }
}

/// What a line acts on, resolved from the snapshot and the live desktop.
#[derive(Default)]
struct Target {
    /// Live window.
    window: Option<WindowInfo>,
    /// Snapshot element.
    element: Option<Element>,
    /// Resolved `.desktop` entry (launch).
    entry: Option<DesktopEntry>,
    /// argv to launch.
    argv: Option<Vec<String>>,
}

struct Run<'a, 'd> {
    deps: &'a ActDeps<'d>,
    mode: Mode,
    snapshot: Option<StoredSnapshot>,
    started: u64,
    deadline: Instant,
    binds: Option<Result<Vec<Chord>, String>>,
    /// The pilot lease state (`mode: pilot` only).
    pilot: Option<pilot::Pilot>,
}

fn element_action(cmd: &Command) -> Option<ElementAction> {
    Some(match cmd {
        Command::Press(_) => ElementAction::Press,
        Command::Focus(_) => ElementAction::Focus,
        Command::Check(_) => ElementAction::Toggle,
        Command::Select(_) => ElementAction::Select,
        Command::Value { value, .. } => ElementAction::SetValue(*value),
        Command::Scroll { dir, amount, .. } => ElementAction::Scroll {
            dir: *dir,
            amount: *amount,
        },
        Command::Set { text, .. } => ElementAction::SetText(text.clone()),
        Command::Insert { text, .. } => ElementAction::InsertText(text.clone()),
        _ => return None,
    })
}

fn describe(e: &Element) -> String {
    format!("{} {} {:?}", e.id, e.role, e.name)
}

impl Run<'_, '_> {
    fn stopped(&self) -> bool {
        self.deps.latch.still_current(self.started).is_err()
    }

    fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    async fn desktop(&self) -> Result<Desktop, Out> {
        self.deps
            .compositor
            .desktop()
            .await
            .map_err(|e| backend_out(&e, "reading windows"))
    }

    async fn binds(&mut self) -> Result<Vec<Chord>, String> {
        if self.binds.is_none() {
            self.binds = Some(
                self.deps
                    .compositor
                    .binds()
                    .await
                    .map_err(|e| e.to_string()),
            );
        }
        self.binds.clone().unwrap_or_else(|| Ok(Vec::new()))
    }

    fn snapshot_element(&self, id: ElementRef) -> Result<(&StoredSnapshot, Element), Out> {
        let s = self.snapshot.as_ref().ok_or_else(|| {
            Out::failed(
                codes::STALE_SNAPSHOT,
                "this line needs a snapshot from observe",
            )
        })?;
        let e = s.element(id).cloned().ok_or_else(|| {
            Out::failed(
                codes::NOT_FOUND,
                format!(
                    "{id} is not in snapshot {}; call observe again",
                    s.snapshot.id
                ),
            )
        })?;
        Ok((s, e))
    }

    /// The snapshot's window, live: same address, same pid.
    fn live_snapshot_window(
        &self,
        s: &StoredSnapshot,
        desktop: &Desktop,
    ) -> Result<WindowInfo, Out> {
        let changed = |m: String| {
            Out::failed(
                codes::TARGET_CHANGED,
                format!("target changed: {m}; re-observe"),
            )
        };
        let w = desktop
            .windows
            .iter()
            .find(|w| w.address == s.window.address)
            .ok_or_else(|| {
                changed(format!(
                    "window {} ({}) is gone",
                    s.window.id, s.window.address
                ))
            })?;
        if w.pid != s.window.pid {
            return Err(changed(format!(
                "window {} now belongs to pid {} (was {})",
                s.window.address, w.pid, s.window.pid
            )));
        }
        Ok(w.clone())
    }

    async fn resolve(&self, cmd: &Command) -> Result<Target, Out> {
        let mut t = Target::default();
        if let Some(id) = cmd.element() {
            let (s, e) = self.snapshot_element(id)?;
            let desktop = self.desktop().await?;
            t.window = Some(self.live_snapshot_window(s, &desktop)?);
            t.element = Some(e);
        } else if let Some(r) = cmd.window() {
            let desktop = self.desktop().await?;
            t.window = Some(
                desktop
                    .windows
                    .iter()
                    .find(|w| w.id == r)
                    .cloned()
                    .ok_or_else(|| {
                        Out::failed(
                            codes::NOT_FOUND,
                            format!("{r} is not an open window; call op=windows"),
                        )
                    })?,
            );
        } else if let Command::Key { to: None, .. } | Command::Type(_) = cmd {
            let desktop = self.desktop().await?;
            // Assist denies these lines anyway; a dry run predicts pilot.
            t.window = pilot::keyboard_target(
                self.pilot.as_ref().and_then(pilot::Pilot::driving),
                self.snapshot.as_ref(),
                &desktop,
            );
        } else if cmd.is_pointer() {
            // `@x,y` lives in the snapshot's window.
            let s = self.snapshot.as_ref().ok_or_else(|| {
                Out::failed(
                    codes::STALE_SNAPSHOT,
                    "this line needs a snapshot from observe",
                )
            })?;
            let desktop = self.desktop().await?;
            t.window = Some(self.live_snapshot_window(s, &desktop)?);
        } else if let Command::Launch(q) = cmd {
            t.entry = self.deps.apps.resolve(q);
            if let Some(e) = t.entry.as_ref().filter(|e| e.terminal) {
                return Err(Out::failed(
                    codes::UNSUPPORTED,
                    format!(
                        "{} is a terminal application (Terminal=true); launch a terminal instead",
                        e.id
                    ),
                ));
            }
            t.argv = Some(match &t.entry {
                Some(e) => e.argv().map_err(|err| {
                    Out::failed(
                        codes::BACKEND_ERROR,
                        format!("{}: bad Exec in {}: {err}", e.id, e.path.display()),
                    )
                })?,
                None => exec_argv(q).map_err(|err| {
                    Out::failed(codes::NOT_FOUND, format!("cannot run {q:?}: {err}"))
                })?,
            });
        }
        Ok(t)
    }

    /// Mode table plus policy, with every finding of the full context.
    async fn verdict(&mut self, cmd: &Command, t: &Target) -> Verdict {
        if !mode_allows(cmd, self.mode) {
            return Verdict::Deny {
                reason: Reason::ModeNotAllowed,
            };
        }
        let binds = if matches!(cmd, Command::Key { .. }) {
            match self.binds().await {
                Ok(b) => b,
                // Fail closed: without the bind list every chord could be one.
                Err(e) => {
                    tracing::warn!("cannot read compositor binds: {e}");
                    return Verdict::Deny {
                        reason: Reason::CompositorBind,
                    };
                }
            }
        } else {
            Vec::new()
        };
        let ctx = Context {
            mode: self.mode,
            window: t.window.as_ref().map(|w| WindowMeta {
                class: &w.class,
                title: &w.title,
                workspace: &w.workspace,
            }),
            element: t.element.as_ref().map(|e| ElementMeta {
                role: &e.role,
                name: &e.name,
            }),
            compositor_binds: &binds,
            desktop_entry: t.entry.is_some(),
        };
        let mut v = policy::evaluate(cmd, &ctx);
        // The resolved command line goes through the same dangerous-text
        // checks as the launch name (design §0.8).
        if let Some(argv) = &t.argv
            && text_hazard(&argv.join(" ")).is_some()
        {
            v = v.max(Verdict::Deny {
                reason: Reason::DangerousText,
            });
        }
        v
    }

    /// Element target re-verification (design §6.2).
    async fn verify(&self, cmd: &Command, t: &Target) -> Result<(), Out> {
        let (Some(id), Some(_)) = (cmd.element(), &t.element) else {
            if let Some(w) = &t.window
                && cmd.window().is_some()
            {
                // Window lines: still there, same pid.
                let desktop = self.desktop().await?;
                if !desktop
                    .windows
                    .iter()
                    .any(|l| l.address == w.address && l.pid == w.pid)
                {
                    return Err(Out::failed(
                        codes::TARGET_CHANGED,
                        format!("target changed: window {} is gone; call op=windows", w.id),
                    ));
                }
            }
            return Ok(());
        };
        if matches!(cmd, Command::Wait(_)) {
            return Ok(());
        }
        let s = self
            .snapshot
            .as_ref()
            .ok_or_else(|| Out::failed(codes::STALE_SNAPSHOT, "this line needs a snapshot"))?;
        let desktop = self.desktop().await?;
        let window = self.live_snapshot_window(s, &desktop)?;
        let a11y = self
            .deps
            .a11y
            .ok_or_else(|| Out::failed(codes::BACKEND_ERROR, "accessibility is not available"))?;
        let expected = s
            .identity(id)
            .ok_or_else(|| Out::failed(codes::NOT_FOUND, format!("{id} is not in the snapshot")))?;
        let live = a11y
            .identity(&s.snapshot.id, id, &window)
            .await
            .map_err(|e| backend_out(&e, "re-verifying the target"))?;
        verify_target(&expected, &live)
            .map_err(|m| Out::failed(codes::TARGET_CHANGED, m.to_string()))
    }

    async fn line(&mut self, cmd: &Command) -> Out {
        let t = match self.resolve(cmd).await {
            Ok(t) => t,
            Err(o) => return o,
        };
        let verdict = self.verdict(cmd, &t).await;
        if let Verdict::Deny { reason } = verdict {
            return Out::denied(reason);
        }
        if let Err(o) = self.verify(cmd, &t).await {
            return o;
        }
        if let Verdict::Confirm { reason } = verdict {
            if self.mode == Mode::DryRun {
                if let Some(o) = self.dry_check(cmd, &t).await {
                    return o;
                }
                return Out::skipped(
                    codes::WOULD_CONFIRM,
                    format!(
                        "would ask the operator first ({}: {}), then {}",
                        reason.code(),
                        reason.message(),
                        self.plan(cmd, &t)
                    ),
                );
            }
            if let Some(o) = self.confirm(cmd, &t, reason).await {
                return o;
            }
            // Answering the prompt moved the operator's pointer: that is not
            // a takeover. Re-arm the indicator, which may have timed out.
            if let Some(p) = self.pilot.as_mut() {
                p.after_prompt(self.deps).await;
            }
            if self.stopped() {
                return Out::skipped(codes::STOPPED, "stop was called while the prompt was up");
            }
            if let Err(o) = self.verify(cmd, &t).await {
                return o;
            }
        }
        if self.mode == Mode::DryRun {
            if let Some(o) = self.dry_check(cmd, &t).await {
                return o;
            }
            return Out::skipped(codes::DRY_RUN, format!("would {}", self.plan(cmd, &t)));
        }
        self.execute(cmd, &t).await
    }

    /// Dry-run feasibility of element actions (interfaces seen by the walk)
    /// and of pointer coordinates (mapped against the live window).
    async fn dry_check(&self, cmd: &Command, t: &Target) -> Option<Out> {
        if cmd.is_pointer() {
            let (Some(s), Some(w)) = (self.snapshot.as_ref(), t.window.as_ref()) else {
                return None;
            };
            let desktop = match self.desktop().await {
                Ok(d) => d,
                Err(o) => return Some(o),
            };
            return pilot::map_points(cmd, s.snapshot.image_map.as_ref(), w, &desktop).err();
        }
        let (Some(action), Some(id), Some(s), Some(a)) = (
            element_action(cmd),
            cmd.element(),
            self.snapshot.as_ref(),
            self.deps.a11y,
        ) else {
            return None;
        };
        a.check_action(&s.snapshot.id, id, &action)
            .err()
            .map(|e| backend_out(&e, &format!("{} {id}", action.name())))
    }

    /// One-line description of what executing would do.
    fn plan(&self, cmd: &Command, t: &Target) -> String {
        let win = t
            .window
            .as_ref()
            .map(|w| format!("{} ({} {:?}, {})", w.id, w.class, w.title, w.workspace))
            .unwrap_or_default();
        match (cmd, &t.element) {
            (Command::Wait(_), _) => cmd.to_string(),
            (_, Some(e)) => format!(
                "{} {} in {win}",
                element_action(cmd).map_or("act on", |a| a.name()),
                describe(e)
            ),
            (Command::Launch(q), _) => {
                let argv = t.argv.clone().unwrap_or_default();
                match &t.entry {
                    Some(e) => format!(
                        "launch {} ({:?}) into {AGENT_WORKSPACE} as {argv:?}",
                        e.id, e.name
                    ),
                    None => format!(
                        "run {q:?} as {argv:?} into {AGENT_WORKSPACE} (not a .desktop entry)"
                    ),
                }
            }
            (Command::WindowTo { dest, .. }, _) => {
                format!("move {win} to {}", dest_name(dest))
            }
            (Command::Close(_), _) => format!("close {win}"),
            (Command::ShowAgent, _) => format!("show {AGENT_WORKSPACE}"),
            (Command::HideAgent, _) => format!("hide {AGENT_WORKSPACE}"),
            // Never echo entered text.
            (Command::Type(text), _) => format!(
                "type {} characters into {win} with the virtual keyboard",
                text.chars().count()
            ),
            (Command::Key { chord, .. }, _) => {
                format!("send {chord} to {win} with the virtual keyboard")
            }
            (c, _) if c.is_pointer() => format!("{c} in {win} with the virtual pointer"),
            _ => cmd.to_string(),
        }
    }

    /// Asks the operator; `None` means Allow.
    async fn confirm(&mut self, cmd: &Command, t: &Target, reason: Reason) -> Option<Out> {
        let needs = |code, detail: String| {
            Some(Out::new(LineStatus::NeedsConfirmation, Some(code), detail))
        };
        let Some(prompt) = self.deps.prompt else {
            return needs(codes::PROMPT_UNAVAILABLE, "no prompt available (no notification service); ask the operator to do this themselves".into());
        };
        let Some(_slot) = self.deps.activity.try_prompt((self.deps.now_ms)()) else {
            return needs(codes::PROMPT_PENDING, "another confirmation prompt is waiting for the operator; try again after it is answered".into());
        };
        let req = PromptRequest {
            line: cmd.to_string(),
            window_class: t.window.as_ref().map(|w| w.class.clone()),
            window_title: t.window.as_ref().map(|w| w.title.clone()),
            target: t
                .element
                .as_ref()
                .map(describe)
                .or_else(|| match (cmd, &t.entry) {
                    (Command::Launch(_), Some(e)) => Some(format!("{} ({})", e.name, e.id)),
                    (Command::Launch(_), None) => t.argv.as_ref().map(|a| format!("{a:?}")),
                    _ => None,
                }),
            reason: format!("{}: {}", reason.code(), reason.message()),
        };
        let latch = self.deps.latch;
        let started = self.started;
        let cancelled = move || latch.still_current(started).is_err();
        let t0 = Instant::now();
        let outcome = prompt
            .confirm(&req, self.deps.config.prompt_timeout, &cancelled)
            .await;
        // Prompt waits do not count against the act deadline.
        self.deadline += t0.elapsed();
        tracing::info!(verb = cmd.verb(), ?outcome, "confirmation");
        match outcome {
            PromptOutcome::Allow => None,
            PromptOutcome::Deny | PromptOutcome::Closed => Some(Out::new(
                LineStatus::Denied,
                Some(codes::DENIED_BY_OPERATOR),
                "the operator denied this",
            )),
            PromptOutcome::Timeout => needs(
                codes::PROMPT_TIMEOUT,
                format!(
                    "the operator did not answer within {} s; tell them and try again if they want it",
                    self.deps.config.prompt_timeout.as_secs()
                ),
            ),
            PromptOutcome::Cancelled => Some(Out::skipped(
                codes::STOPPED,
                "stop was called while the prompt was up",
            )),
            PromptOutcome::Unavailable(m) => needs(codes::PROMPT_UNAVAILABLE, m),
        }
    }

    async fn execute(&mut self, cmd: &Command, t: &Target) -> Out {
        if let Some(action) = element_action(cmd) {
            let (Some(id), Some(s), Some(e)) = (cmd.element(), self.snapshot.as_ref(), &t.element)
            else {
                return Out::failed(codes::STALE_SNAPSHOT, "no snapshot");
            };
            let Some(a) = self.deps.a11y else {
                return Out::failed(codes::BACKEND_ERROR, "accessibility is not available");
            };
            // Pilot: no EditableText (Chromium, Electron) → focus and type.
            if self.mode == Mode::Pilot
                && let ElementAction::SetText(text) | ElementAction::InsertText(text) = &action
                && matches!(
                    a.check_action(&s.snapshot.id, id, &action),
                    Err(BackendError::Unsupported(_))
                )
            {
                let replace = matches!(action, ElementAction::SetText(_));
                let (deps, started) = (self.deps, self.started);
                let (Some(p), Some(snap)) = (self.pilot.as_mut(), self.snapshot.as_ref()) else {
                    return Out::failed(codes::INPUT_UNAVAILABLE, "no pilot lease");
                };
                return p.edit(deps, started, snap, id, e, text, replace).await;
            }
            return match a.perform(&s.snapshot.id, id, &action).await {
                Ok(how) => Out::done(format!("{} {} ({how})", action.name(), describe(e))),
                Err(err) => backend_out(&err, &format!("{} {id}", action.name())),
            };
        }
        match cmd {
            Command::Launch(q) => self.launch(q, t).await,
            Command::WindowTo { dest, .. } => {
                let Some(w) = &t.window else {
                    return Out::failed(codes::NOT_FOUND, "no window");
                };
                let ws = dest_name(dest);
                if w.workspace == ws {
                    return Out::done(format!("{} is already on {ws}", w.id));
                }
                match self.deps.compositor.move_window(&w.address, &ws).await {
                    Ok(()) => Out::done(format!(
                        "moved {} ({}) from {} to {ws}",
                        w.id, w.class, w.workspace
                    )),
                    Err(e) => backend_out(&e, "moving the window"),
                }
            }
            Command::Close(_) => {
                let Some(w) = &t.window else {
                    return Out::failed(codes::NOT_FOUND, "no window");
                };
                match self.deps.compositor.close_window(&w.address).await {
                    Ok(()) => Out::done(format!(
                        "asked {} ({} {:?}) to close",
                        w.id, w.class, w.title
                    )),
                    Err(e) => backend_out(&e, "closing the window"),
                }
            }
            Command::ShowAgent | Command::HideAgent => {
                let want = matches!(cmd, Command::ShowAgent);
                let desktop = match self.desktop().await {
                    Ok(d) => d,
                    Err(o) => return o,
                };
                if agent_shown(&desktop) == want {
                    return Out::done(format!(
                        "{AGENT_WORKSPACE} is already {}",
                        if want { "shown" } else { "hidden" }
                    ));
                }
                match self
                    .deps
                    .compositor
                    .toggle_special(AGENT_SPECIAL_NAME)
                    .await
                {
                    Ok(()) => Out::done(format!(
                        "{} {AGENT_WORKSPACE}",
                        if want { "showed" } else { "hid" }
                    )),
                    Err(e) => backend_out(&e, "toggling the agent workspace"),
                }
            }
            Command::Wait(WaitFor::Ms(ms)) => self.wait_ms(*ms).await,
            Command::Wait(WaitFor::Element(id)) => self.wait_element(*id).await,
            Command::Wait(WaitFor::Title(text)) => self.wait_title(text, t).await,
            Command::Type(_)
            | Command::Key { .. }
            | Command::Click { .. }
            | Command::Drag { .. }
            | Command::Move(_)
            | Command::Wheel { .. } => {
                let (deps, started) = (self.deps, self.started);
                let Some(p) = self.pilot.as_mut() else {
                    return Out::failed(
                        codes::INPUT_UNAVAILABLE,
                        "pilot input needs mode \"pilot\"",
                    );
                };
                let Some(w) = &t.window else {
                    return Out::failed(
                        codes::NOT_FOUND,
                        "no target window (observe a window or name one with `to wN`)",
                    );
                };
                let map = self.snapshot.as_ref().and_then(|s| s.snapshot.image_map);
                p.input(deps, started, cmd, w, map).await
            }
            _ => Out::failed(
                codes::NOT_IMPLEMENTED,
                format!("`{}` is not implemented", cmd.verb()),
            ),
        }
    }

    /// Sleeps up to `d` in poll slices; `Err` when stopped.
    async fn sleep_checked(&self, d: Duration) -> Result<(), Out> {
        let end = Instant::now() + d;
        loop {
            if self.stopped() {
                return Err(Out::skipped(
                    codes::STOPPED,
                    "stop was called during the wait",
                ));
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            tokio::time::sleep(left.min(self.deps.config.poll)).await;
        }
    }

    async fn wait_ms(&self, ms: u32) -> Out {
        let want = Duration::from_millis(u64::from(ms));
        let left = self.remaining();
        if let Err(o) = self.sleep_checked(want.min(left)).await {
            return o;
        }
        if want > left {
            return Out::skipped(codes::DEADLINE, "the act deadline passed during the wait");
        }
        Out::done(format!("waited {ms} ms"))
    }

    fn wait_budget(&self) -> Duration {
        self.remaining().min(self.deps.config.max_wait_for)
    }

    async fn wait_element(&self, id: ElementRef) -> Out {
        let (s, _) = match self.snapshot_element(id) {
            Ok(x) => x,
            Err(o) => return o,
        };
        let Some(a) = self.deps.a11y else {
            return Out::failed(codes::BACKEND_ERROR, "accessibility is not available");
        };
        let snap = s.snapshot.id.clone();
        let address = s.window.address.clone();
        let budget = self.wait_budget();
        let end = Instant::now() + budget;
        loop {
            if let Ok(d) = self.desktop().await
                && let Some(w) = d.windows.iter().find(|w| w.address == address)
                && let Ok(live) = a.identity(&snap, id, w).await
                && live.bounds.w > 0
                && live.bounds.h > 0
            {
                return Out::done(format!("{id} is showing at {}", live.bounds));
            }
            if Instant::now() >= end {
                return Out::failed(
                    codes::WAIT_TIMEOUT,
                    format!("{id} did not show within {} ms", budget.as_millis()),
                );
            }
            if let Err(o) = self
                .sleep_checked(self.deps.config.poll.max(Duration::from_millis(50)) * 2)
                .await
            {
                return o;
            }
        }
    }

    async fn wait_title(&self, text: &str, t: &Target) -> Out {
        let needle = text.to_lowercase();
        // The snapshot's window when there is one, else any window.
        let address = self
            .snapshot
            .as_ref()
            .map(|s| s.window.address.clone())
            .or_else(|| t.window.as_ref().map(|w| w.address.clone()));
        let budget = self.wait_budget();
        let end = Instant::now() + budget;
        loop {
            if let Ok(d) = self.desktop().await
                && let Some(w) = d.windows.iter().find(|w| {
                    address.as_ref().is_none_or(|a| &w.address == a)
                        && w.title.to_lowercase().contains(&needle)
                })
            {
                return Out::done(format!("{} title is {:?}", w.id, w.title));
            }
            if Instant::now() >= end {
                return Out::failed(
                    codes::WAIT_TIMEOUT,
                    format!("no matching title within {} ms", budget.as_millis()),
                );
            }
            if let Err(o) = self
                .sleep_checked(self.deps.config.poll.max(Duration::from_millis(50)) * 2)
                .await
            {
                return o;
            }
        }
    }

    async fn launch(&self, query: &str, t: &Target) -> Out {
        let Some(argv) = &t.argv else {
            return Out::failed(codes::NOT_FOUND, format!("nothing to run for {query:?}"));
        };
        let mut classes = t
            .entry
            .as_ref()
            .map(DesktopEntry::window_classes)
            .unwrap_or_default();
        let program = program_name(argv);
        if let Some(p) = &program
            && !classes.contains(&p.to_lowercase())
        {
            classes.push(p.to_lowercase());
        }
        // Subscribe before launching so no window is missed.
        let mut events = self.deps.compositor.window_events();
        if let Err(e) = self.deps.compositor.launch(argv, AGENT_WORKSPACE).await {
            return backend_out(&e, "launching");
        }
        let what = t
            .entry
            .as_ref()
            .map_or_else(|| format!("{argv:?}"), |e| format!("{} ({})", e.id, e.name));
        let Some(rx) = events.as_mut() else {
            return Out::done(format!(
                "launched {what} into {AGENT_WORKSPACE} (no window events to follow)"
            ));
        };
        let watch = self.deps.config.launch_watch.min(self.remaining());
        let report = self
            .follow_launch(rx, &classes, program.as_deref(), watch)
            .await;
        Out::done(format!("launched {what} into {AGENT_WORKSPACE}; {report}"))
    }

    /// Follows `openwindow` events for `watch`; windows of the app that open
    /// outside the agent workspace (single-instance apps ignore the rule) are
    /// moved there without following.
    async fn follow_launch(
        &self,
        rx: &mut tokio::sync::broadcast::Receiver<WindowEvent>,
        classes: &[String],
        program: Option<&str>,
        watch: Duration,
    ) -> String {
        let mut end = tokio::time::Instant::now() + watch;
        let mut landed = Vec::new();
        let mut moved = Vec::new();
        let mut failed = Vec::new();
        loop {
            if self.stopped() {
                break;
            }
            let ev = tokio::select! {
                ev = rx.recv() => ev,
                _ = tokio::time::sleep_until(end) => break,
                _ = tokio::time::sleep(self.deps.config.poll) => continue,
            };
            let (address, workspace, class) = match ev {
                Ok(WindowEvent::Opened {
                    address,
                    workspace,
                    class,
                    ..
                }) => (address, workspace, class),
                Ok(_) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(missed = n, "launch watch lagged behind window events");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            if workspace == AGENT_WORKSPACE {
                if self.belongs(&address, &class, classes, program).await {
                    landed.push(address);
                    // A fresh process honoured the rule; only its follow-up
                    // windows (splash → main) are still worth waiting for.
                    end = end.min(tokio::time::Instant::now() + LANDED_GRACE);
                }
                continue;
            }
            if !self.belongs(&address, &class, classes, program).await {
                continue;
            }
            match self
                .deps
                .compositor
                .move_window(&address, AGENT_WORKSPACE)
                .await
            {
                Ok(()) => {
                    tracing::info!(%address, %class, from = %workspace, "moved launched window into the agent workspace");
                    moved.push(format!("{address} from {workspace}"));
                }
                Err(e) => failed.push(format!("{address} on {workspace}: {e}")),
            }
        }
        let mut parts = Vec::new();
        if !landed.is_empty() {
            parts.push(format!("window {} opened there", landed.join(", ")));
        }
        if !moved.is_empty() {
            parts.push(format!("moved {} into it", moved.join(", ")));
        }
        if !failed.is_empty() {
            parts.push(format!("could not move {}", failed.join(", ")));
        }
        if parts.is_empty() {
            parts.push(format!(
                "no window of it opened within {:.1} s (it may still be starting)",
                watch.as_secs_f32()
            ));
        }
        parts.join("; ")
    }

    /// Whether a new window is the launched app's: its class matches, or its
    /// process runs the launched program.
    async fn belongs(
        &self,
        address: &str,
        class: &str,
        classes: &[String],
        program: Option<&str>,
    ) -> bool {
        if classes.iter().any(|c| *c == class.to_lowercase()) {
            return true;
        }
        let Some(program) = program else {
            return false;
        };
        let Ok(d) = self.deps.compositor.desktop().await else {
            return false;
        };
        d.windows
            .iter()
            .find(|w| w.address == address)
            .is_some_and(|w| process_runs(w.pid, program))
    }
}

fn dest_name(d: &Destination) -> String {
    match d {
        Destination::Agent => AGENT_WORKSPACE.to_owned(),
        Destination::Workspace(w) => w.clone(),
    }
}

/// Whether the agent workspace is shown on the focused monitor.
fn agent_shown(d: &Desktop) -> bool {
    let focused = d
        .monitors
        .iter()
        .find(|m| m.focused)
        .map(|m| m.name.as_str());
    d.workspaces
        .iter()
        .any(|w| w.name == AGENT_WORKSPACE && w.visible && focused.is_none_or(|f| f == w.monitor))
}

/// Whether process `pid` runs `program` (`/proc/<pid>/exe` or `comm`).
fn process_runs(pid: u32, program: &str) -> bool {
    if pid == 0 {
        return false;
    }
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_owned());
    // `comm` is truncated to 15 bytes by the kernel.
    exe.as_deref() == Some(program)
        || comm.is_some_and(|c| {
            !c.is_empty() && (c == program || (c.len() == 15 && program.starts_with(&c)))
        })
}

#[cfg(test)]
mod tests;
